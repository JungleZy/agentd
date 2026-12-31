#!/usr/bin/env python3
"""Run the chat UI against a real headless Chrome instance.

This test intentionally uses Chrome DevTools Protocol directly so it does not
require npm, Playwright, or a browser automation service in the repository.
"""

from __future__ import annotations

import base64
import json
import os
import socket
import shutil
import struct
import subprocess
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid


ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CHROME = os.environ.get("AGENTD_E2E_CHROME", "/opt/google/chrome/chrome")
SCREENSHOT = os.environ.get("AGENTD_E2E_SCREENSHOT")


def http_json(url: str, method: str = "GET", body=None, token: str | None = None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(url, data=data, method=method)
    if body is not None:
        request.add_header("content-type", "application/json")
    if token:
        request.add_header("authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            payload = response.read()
            return response.status, (json.loads(payload.decode()) if payload else None)
    except urllib.error.HTTPError as error:
        detail = error.read().decode(errors="replace")
        raise AssertionError(f"{method} {url} returned {error.code}: {detail}") from error


class DevTools:
    def __init__(self, websocket_url: str):
        parsed = urllib.parse.urlsplit(websocket_url)
        self.sock = socket.create_connection((parsed.hostname, parsed.port), timeout=10)
        key = base64.b64encode(os.urandom(16)).decode()
        path = parsed.path or "/"
        self.sock.sendall(
            (
                f"GET {path} HTTP/1.1\r\n"
                f"Host: {parsed.hostname}:{parsed.port}\r\n"
                "Upgrade: websocket\r\n"
                "Connection: Upgrade\r\n"
                f"Sec-WebSocket-Key: {key}\r\n"
                "Sec-WebSocket-Version: 13\r\n\r\n"
            ).encode()
        )
        response = self._read_until(b"\r\n\r\n")
        if b" 101 " not in response:
            raise AssertionError(f"CDP websocket handshake failed: {response!r}")
        self.next_id = 0

    def _read_until(self, marker: bytes) -> bytes:
        data = b""
        while marker not in data:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise AssertionError("socket closed during CDP handshake")
            data += chunk
        return data

    def _frame(self, payload: bytes) -> bytes:
        mask = os.urandom(4)
        length = len(payload)
        if length < 126:
            header = bytes([0x81, 0x80 | length])
        elif length < 65536:
            header = bytes([0x81, 0x80 | 126]) + struct.pack("!H", length)
        else:
            header = bytes([0x81, 0x80 | 127]) + struct.pack("!Q", length)
        masked = bytes(value ^ mask[index % 4] for index, value in enumerate(payload))
        return header + mask + masked

    def _recv_exact(self, size: int) -> bytes:
        data = bytearray()
        while len(data) < size:
            chunk = self.sock.recv(size - len(data))
            if not chunk:
                raise AssertionError("CDP websocket closed")
            data.extend(chunk)
        return bytes(data)

    def _recv(self) -> bytes:
        header = self._recv_exact(2)
        opcode = header[0] & 0x0F
        length = header[1] & 0x7F
        if length == 126:
            length = struct.unpack("!H", self._recv_exact(2))[0]
        elif length == 127:
            length = struct.unpack("!Q", self._recv_exact(8))[0]
        masked = header[1] & 0x80
        mask = self._recv_exact(4) if masked else b""
        payload = self._recv_exact(length)
        if masked:
            payload = bytes(value ^ mask[index % 4] for index, value in enumerate(payload))
        if opcode == 0x8:
            raise AssertionError("CDP websocket closed by browser")
        if opcode != 0x1:
            return self._recv()
        return payload

    def evaluate(self, expression: str):
        self.next_id += 1
        request_id = self.next_id
        message = {
            "id": request_id,
            "method": "Runtime.evaluate",
            "params": {
                "expression": expression,
                "awaitPromise": True,
                "returnByValue": True,
                "userGesture": True,
            },
        }
        self.sock.sendall(self._frame(json.dumps(message).encode()))
        while True:
            response = json.loads(self._recv().decode())
            if response.get("id") != request_id:
                continue
            if "exceptionDetails" in response.get("result", {}):
                raise AssertionError(response["result"]["exceptionDetails"])
            result = response.get("result", {}).get("result", {})
            if "value" in result:
                return result["value"]
            return None

    def command(self, method: str, params=None):
        self.next_id += 1
        request_id = self.next_id
        message = {"id": request_id, "method": method, "params": params or {}}
        self.sock.sendall(self._frame(json.dumps(message).encode()))
        while True:
            response = json.loads(self._recv().decode())
            if response.get("id") != request_id:
                continue
            if "error" in response:
                raise AssertionError(response["error"])
            return response.get("result", {})

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


def wait_for(predicate, timeout=15, description="condition"):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            value = predicate()
        except (OSError, urllib.error.URLError):
            value = False
        if value:
            return value
        time.sleep(0.15)
    raise AssertionError(f"timed out waiting for {description}")


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def main():
    if not os.path.exists(CHROME):
        raise SystemExit(f"Chrome not found at {CHROME}")
    binary = os.path.join(ROOT, "target", "debug", "agentd")
    if not os.path.exists(binary):
        subprocess.run(["cargo", "build", "-p", "agentd"], cwd=ROOT, check=True)
    port = free_port()
    cdp_port = free_port()
    remote_port = free_port()
    base = f"http://127.0.0.1:{port}"
    remote_base = f"http://127.0.0.1:{remote_port}"
    data_dir = tempfile.mkdtemp(prefix="agentd-e2e-data-")
    remote_data_dir = tempfile.mkdtemp(prefix="agentd-e2e-remote-data-")
    chrome_dir = tempfile.mkdtemp(prefix="agentd-e2e-chrome-")
    project_dir = tempfile.mkdtemp(prefix="agentd-e2e-project-")
    remote_project_dir = tempfile.mkdtemp(prefix="agentd-e2e-remote-project-")
    remote_readonly_project_dir = tempfile.mkdtemp(prefix="agentd-e2e-remote-readonly-project-")
    recovered_project_dir = tempfile.mkdtemp(prefix="agentd-e2e-recovered-project-")
    ui_project_dir = tempfile.mkdtemp(prefix="agentd-e2e-ui-project-")
    artifact_path = os.path.join(data_dir, "browser-artifact.txt")
    with open(artifact_path, "w", encoding="utf-8") as artifact_file:
        artifact_file.write("browser artifact")
    source_file = os.path.join(project_dir, "README.md")
    with open(source_file, "w", encoding="utf-8") as project_file:
        project_file.write("browser file\n")
    subprocess.run(["git", "init", "-b", "main"], cwd=project_dir, check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["git", "config", "user.name", "agentd-e2e"], cwd=project_dir, check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["git", "config", "user.email", "agentd-e2e@example.test"], cwd=project_dir, check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["git", "add", "README.md"], cwd=project_dir, check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["git", "commit", "-m", "initial"], cwd=project_dir, check=True, stdout=subprocess.DEVNULL)
    service = None
    remote_service = None
    chrome = None
    devtools = None
    try:
        service = subprocess.Popen(
            [binary, "serve", "--bind", f"127.0.0.1:{port}", "--data-dir", data_dir],
            cwd=ROOT,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        wait_for(lambda: http_json(f"{base}/api/v1/health")[0] == 200, description="agentd health")

        scopes = ["host:read", "project:read", "project:write", "task:write", "run:control", "terminal:operate", "file:read", "file:write"]
        admin_scopes = [*scopes, "host:admin"]
        remote_environment = os.environ.copy()
        remote_environment["AGENTD_CORS_ORIGINS"] = base
        remote_service = subprocess.Popen(
            [binary, "serve", "--bind", f"127.0.0.1:{remote_port}", "--data-dir", remote_data_dir],
            cwd=ROOT,
            env=remote_environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        wait_for(lambda: http_json(f"{remote_base}/api/v1/health")[0] == 200, description="remote agentd health")
        _, remote_pair = http_json(f"{remote_base}/api/v1/pair/create", "POST", {
            "client_name": "browser-remote-e2e",
            "requested_scopes": admin_scopes,
            "expires_in_secs": 300,
        })
        remote_fragment = urllib.parse.urlsplit(remote_pair["invitation"]).fragment
        _, remote_exchanged = http_json(f"{remote_base}/api/v1/pair/exchange", "POST", {
            "protocol": 1,
            "bootstrap_token": remote_fragment,
            "client_name": "browser-remote-api",
            "requested_scopes": admin_scopes,
        })
        remote_token = remote_exchanged["refresh_token"]
        remote_project_id = http_json(f"{remote_base}/api/v1/projects", "POST", {
            "name": "Remote Browser E2E",
            "root_path": remote_project_dir,
        }, remote_token)[1]["project"]["id"]
        _, remote_ui_pair = http_json(f"{remote_base}/api/v1/pair/create", "POST", {
            "client_name": "browser-remote-ui",
            "requested_scopes": scopes,
            "expires_in_secs": 300,
        })
        readonly_scopes = ["host:read", "project:read", "file:read"]
        _, remote_readonly_pair = http_json(f"{remote_base}/api/v1/pair/create", "POST", {
            "client_name": "browser-remote-readonly-ui",
            "requested_scopes": readonly_scopes,
            "expires_in_secs": 300,
        })
        remote_readonly_project_id = http_json(f"{remote_base}/api/v1/projects", "POST", {
            "name": "Remote Readonly E2E",
            "root_path": remote_readonly_project_dir,
        }, remote_token)[1]["project"]["id"]
        _, pair = http_json(f"{base}/api/v1/pair/create", "POST", {
            "client_name": "browser-e2e",
            "requested_scopes": scopes,
            "expires_in_secs": 300,
        })
        fragment = urllib.parse.urlsplit(pair["invitation"]).fragment
        _, exchanged = http_json(f"{base}/api/v1/pair/exchange", "POST", {
            "protocol": 1,
            "bootstrap_token": fragment,
            "client_name": "browser-e2e",
            "requested_scopes": scopes,
        })
        token = exchanged["refresh_token"]
        project_id = http_json(f"{base}/api/v1/projects", "POST", {
            "name": "Browser E2E",
            "root_path": project_dir,
        }, token)[1]["project"]["id"]
        worktree = http_json(f"{base}/api/v1/projects/{project_id}/worktrees", "POST", {
            "branch": "e2e-review",
            "base_ref": "main",
        }, token)[1]["worktree"]
        with open(os.path.join(worktree["path"], "README.md"), "w", encoding="utf-8") as worktree_file:
            worktree_file.write("worktree browser change\n")
        bot_id = http_json(f"{base}/api/v1/projects/{project_id}/bots", "POST", {
            "name": "E2E worker",
            "role": "developer",
            "agent_kind": "custom",
        }, token)[1]["bot"]["id"]
        coordinator_bot_id = http_json(f"{base}/api/v1/projects/{project_id}/bots", "POST", {
            "name": "E2E coordinator",
            "role": "coordinator",
            "agent_kind": "custom",
        }, token)[1]["bot"]["id"]
        task = http_json(f"{base}/api/v1/projects/{project_id}/tasks", "POST", {
            "title": "Chat browser test",
            "description": "exercise pagination search and unread badges",
            "assignee_bot_id": bot_id,
        }, token)[1]["task"]
        task = http_json(f"{base}/api/v1/tasks/{task['id']}/transition", "POST", {
            "expected_version": task["version"], "status": "ready",
        }, token)[1]["task"]
        task = http_json(f"{base}/api/v1/tasks/{task['id']}/transition", "POST", {
            "expected_version": task["version"], "status": "dispatching",
        }, token)[1]["task"]
        run_id = http_json(f"{base}/api/v1/projects/{project_id}/runs", "POST", {
            "task_id": task["id"], "bot_id": bot_id,
        }, token)[1]["run"]["id"]
        wizard_task = http_json(f"{base}/api/v1/projects/{project_id}/tasks", "POST", {
            "title": "启动向导浏览器测试",
            "description": "one-click launch wizard success path",
            "assignee_bot_id": bot_id,
        }, token)[1]["task"]
        for next_status in ("ready", "dispatching"):
            wizard_task = http_json(f"{base}/api/v1/tasks/{wizard_task['id']}/transition", "POST", {
                "expected_version": wizard_task["version"], "status": next_status,
            }, token)[1]["task"]
        wizard_run_id = http_json(f"{base}/api/v1/projects/{project_id}/runs", "POST", {
            "task_id": wizard_task["id"], "bot_id": bot_id,
        }, token)[1]["run"]["id"]
        wizard_failure_task = http_json(f"{base}/api/v1/projects/{project_id}/tasks", "POST", {
            "title": "启动向导失败重试浏览器测试",
            "description": "one-click launch wizard failure and retry path",
            "assignee_bot_id": bot_id,
        }, token)[1]["task"]
        for next_status in ("ready", "dispatching"):
            wizard_failure_task = http_json(f"{base}/api/v1/tasks/{wizard_failure_task['id']}/transition", "POST", {
                "expected_version": wizard_failure_task["version"], "status": next_status,
            }, token)[1]["task"]
        wizard_failure_run_id = http_json(f"{base}/api/v1/projects/{project_id}/runs", "POST", {
            "task_id": wizard_failure_task["id"], "bot_id": bot_id,
        }, token)[1]["run"]["id"]
        failed_task = http_json(f"{base}/api/v1/projects/{project_id}/tasks", "POST", {
            "title": "失败任务一键重试浏览器测试",
            "description": "任务进入 failed 后通过 Web UI 重置为 ready",
            "assignee_bot_id": bot_id,
        }, token)[1]["task"]
        for next_status in ("ready", "dispatching", "failed"):
            failed_task = http_json(f"{base}/api/v1/tasks/{failed_task['id']}/transition", "POST", {
                "expected_version": failed_task["version"], "status": next_status,
            }, token)[1]["task"]
        dependency_prerequisite = http_json(f"{base}/api/v1/projects/{project_id}/tasks", "POST", {
            "title": "Dependency prerequisite browser test",
            "description": "task used as a dependency source",
            "assignee_bot_id": bot_id,
        }, token)[1]["task"]
        dependency_target = http_json(f"{base}/api/v1/projects/{project_id}/tasks", "POST", {
            "title": "Dependency target browser test",
            "description": "task used to exercise dependency management",
        }, token)[1]["task"]
        schedule_task = http_json(f"{base}/api/v1/projects/{project_id}/tasks", "POST", {
            "title": "Coordinator schedule browser test",
            "description": "ready task dispatched by the Coordinator toolbar",
            "assignee_bot_id": bot_id,
        }, token)[1]["task"]
        schedule_task = http_json(f"{base}/api/v1/tasks/{schedule_task['id']}/transition", "POST", {
            "expected_version": schedule_task["version"], "status": "ready",
        }, token)[1]["task"]
        seeded_message = http_json(f"{base}/api/v1/projects/{project_id}/messages", "POST", {
            "task_id": task["id"],
            "sender_bot_id": bot_id,
            "recipient_bot_id": coordinator_bot_id,
            "body": "seed project group message @E2E worker",
        }, token)[1]["message"]
        delivery_request_id = str(uuid.uuid4())
        first_delivery = http_json(f"{base}/api/v1/projects/{project_id}/deliveries", "POST", {
            "request_id": delivery_request_id,
            "message_id": seeded_message["id"],
            "bot_id": bot_id,
            "task_id": task["id"],
            "actor_role": "authorized_user",
        }, token)[1]["delivery"]
        # A second persisted row for the same message target exercises the
        # frontend's duplicate_target receipt projection without creating any
        # additional task, Run, or provider process.
        second_delivery_request_id = str(uuid.uuid4())
        second_delivery = http_json(f"{base}/api/v1/projects/{project_id}/deliveries", "POST", {
            "request_id": second_delivery_request_id,
            "message_id": seeded_message["id"],
            "bot_id": bot_id,
            "task_id": task["id"],
            "actor_role": "authorized_user",
        }, token)[1]["delivery"]
        for delivery in (first_delivery, second_delivery):
            http_json(f"{base}/api/v1/deliveries/{delivery['id']}/transition", "POST", {
                "request_id": str(uuid.uuid4()),
                "expected_version": delivery["version"],
                "status": "accepted",
                "actor_role": "authorized_user",
            }, token)
        policy_task = http_json(f"{base}/api/v1/projects/{project_id}/tasks", "POST", {
            "title": "Delivery policy browser test",
            "description": "exercise delivery policy evaluation from the Web UI",
            "assignee_bot_id": bot_id,
        }, token)[1]["task"]
        for next_status in ("ready", "dispatching", "running", "review"):
            policy_task = http_json(f"{base}/api/v1/tasks/{policy_task['id']}/transition", "POST", {
                "expected_version": policy_task["version"], "status": next_status,
            }, token)[1]["task"]
        policy_task = http_json(f"{base}/api/v1/tasks/{policy_task['id']}/delivery", "POST", {
            "expected_version": policy_task["version"], "status": "proposed",
        }, token)[1]["task"]
        decision_conflict = http_json(f"{base}/api/v1/projects/{project_id}/decisions", "POST", {
            "request_id": str(uuid.uuid4()),
            "question": "Choose the browser action for token=secret-e2e in /tmp/private-e2e",
            "options": ["approve", "reject"],
        }, token)[1]["decision"]
        decision_answer = http_json(f"{base}/api/v1/projects/{project_id}/decisions", "POST", {
            "request_id": str(uuid.uuid4()),
            "question": "Choose the safe browser action",
            "options": ["approve", "reject"],
        }, token)[1]["decision"]
        command = "for i in $(seq 1 60); do printf 'needle-%s\\n' \"$i\"; sleep .04; done"
        http_json(f"{base}/api/v1/runs/{run_id}/start", "POST", {
            "command": "sh", "args": ["-c", command],
        }, token)
        wait_for(
            lambda: len(http_json(f"{base}/api/v1/runs/{run_id}/messages?limit=100", token=token)[1]["messages"]) >= 55,
            timeout=15,
            description="persisted agent output",
        )

        chrome = subprocess.Popen([
            CHROME, "--headless=new", "--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage",
            f"--remote-debugging-port={cdp_port}", f"--user-data-dir={chrome_dir}",
            "--window-size=1440,1200", f"{base}/",
        ], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        def target():
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{cdp_port}/json/list", timeout=5) as response:
                    pages = json.loads(response.read().decode())
            except (OSError, urllib.error.URLError):
                return None
            return next((page for page in pages if page.get("type") == "page"), None)
        page = wait_for(target, description="Chrome CDP page")
        devtools = DevTools(page["webSocketDebuggerUrl"])
        wait_for(lambda: devtools.evaluate("document.readyState") == "complete", description="Web UI load")
        wait_for(
            lambda: "Browser E2E" in (devtools.evaluate("document.body.textContent") or ""),
            description="project rendered in Web UI",
        )
        wait_for(
            lambda: "e2e-review" in (devtools.evaluate("document.querySelector('#worktrees-list').textContent") or ""),
            description="modified worktree rendered in Web UI",
        )
        wait_for(
            lambda: "seed project group message" in (devtools.evaluate("document.querySelector('#project-messages-list').textContent") or ""),
            description="project group message rendered in Web UI",
        )
        wait_for(
            lambda: "待交付审批" in (devtools.evaluate("document.querySelector('#project-collaboration-cards')?.textContent || ''") or ""),
            description="delivery status card rendered in project group chat",
        )
        wait_for(
            lambda: "accepted" in (devtools.evaluate("document.querySelector('#project-collaboration-cards')?.textContent || ''") or "")
            and "duplicate_target" in (devtools.evaluate("document.querySelector('#project-collaboration-cards')?.textContent || ''") or "")
            and "persisted" in (devtools.evaluate("document.querySelector('#project-collaboration-cards')?.textContent || ''") or ""),
            description="mention delivery planner receipts rendered with stable codes",
        )
        receipt_card_count = devtools.evaluate("document.querySelectorAll('#project-collaboration-cards .collaboration-card-message_delivery').length")
        assert receipt_card_count >= 2, receipt_card_count
        devtools.evaluate("window.__agentdDeliveryFetches = []; window.__agentdDeliveryOriginalFetch = window.fetch; window.fetch = (input, init = {}) => { const url = String(input); if (url.includes('/deliveries')) { window.__agentdDeliveryFetches.push({url, body: init.body || ''}); } return window.__agentdDeliveryOriginalFetch(input, init); }")
        devtools.evaluate("document.querySelector('[data-action=\"retry-mention-delivery\"]')?.click()")
        wait_for(
            lambda: len(devtools.evaluate("window.__agentdDeliveryFetches || []")) >= 1,
            description="same request_id delivery retry sent",
        )
        retry_delivery_requests = devtools.evaluate("JSON.stringify((window.__agentdDeliveryFetches || []).filter(item => item.body).map(item => { try { return JSON.parse(item.body).request_id || ''; } catch (_) { return ''; } }))")
        retry_delivery_requests = json.loads(retry_delivery_requests)
        assert retry_delivery_requests and retry_delivery_requests[-1] in {delivery_request_id, second_delivery_request_id}, retry_delivery_requests
        wait_for(
            lambda: devtools.evaluate("Boolean(document.querySelector('[data-action=\"retry-mention-delivery\"]')) && !document.querySelector('[data-action=\"retry-mention-delivery\"]').disabled"),
            description="delivery retry settles",
        )
        devtools.evaluate("document.querySelector('[data-action=\"retry-mention-delivery\"]')?.click()")
        wait_for(
            lambda: len([item for item in devtools.evaluate("window.__agentdDeliveryFetches || []") if item.get("body")]) >= 2,
            description="same request_id delivery retry can be repeated",
        )
        retry_delivery_requests = devtools.evaluate("JSON.stringify((window.__agentdDeliveryFetches || []).filter(item => item.body).map(item => { try { return JSON.parse(item.body).request_id || ''; } catch (_) { return ''; } }))")
        retry_delivery_requests = json.loads(retry_delivery_requests)
        assert retry_delivery_requests[-1] == retry_delivery_requests[-2], retry_delivery_requests
        devtools.command("Page.reload", {"ignoreCache": True})
        wait_for(lambda: devtools.evaluate("document.readyState") == "complete", description="Web UI reconnect reload")
        wait_for(
            lambda: int(devtools.evaluate("document.querySelectorAll('#project-collaboration-cards .collaboration-card-message_delivery').length") or 0) == receipt_card_count,
            description="reconnect does not duplicate delivery cards",
        )
        wait_for(
            lambda: "Choose the browser action" in (devtools.evaluate("document.querySelector('#needs-you-list')?.textContent || ''") or "")
            and "Choose the browser action for" in (devtools.evaluate("document.querySelector('#needs-you-list')?.textContent || ''") or ""),
            description="Needs You decision cards rendered in project view",
        )
        needs_you_text = devtools.evaluate("document.querySelector('#needs-you-list').textContent || ''") or ""
        assert "secret-e2e" not in needs_you_text
        assert "/tmp/private-e2e" not in needs_you_text
        assert "[已隐藏]" in needs_you_text or "[路径已隐藏]" in needs_you_text
        # An external answer advances the version while the browser is open.
        # The event/reload path must replace the pending card with authoritative
        # state without exposing the server's raw response.
        http_json(f"{base}/api/v1/decisions/{decision_conflict['id']}/answer", "POST", {
            "request_id": str(uuid.uuid4()),
            "expected_version": decision_conflict["version"],
            "answer": "approve",
            "actor_id": exchanged["client_id"],
        }, token)
        wait_for(
            lambda: devtools.evaluate(
                f"document.querySelector('[data-decision-id=\\\"{decision_conflict['id']}\\\"]')?.dataset.decisionStatus"
            ) == "answered",
            description="Needs You conflict refresh shows authoritative answer",
        )
        devtools.evaluate("window.__agentdDecisionFetches = []; window.__agentdDecisionOriginalFetch = window.fetch; window.fetch = (input, init = {}) => { const url = String(input); if (url.includes('/api/v1/decisions/')) { window.__agentdDecisionFetches.push({url, body: init.body || ''}); } return window.__agentdDecisionOriginalFetch(input, init); }")
        wait_for(
            lambda: devtools.evaluate(
                f"[...document.querySelectorAll('#needs-you-list [data-decision-id]')].some(item => item.dataset.decisionId === {json.dumps(decision_answer['id'])} && item.dataset.decisionStatus === 'pending')"
            ),
            description="pending Needs You answer card is interactive",
        )
        devtools.evaluate(f"(() => {{ const card = [...document.querySelectorAll('#needs-you-list [data-decision-id]')].find(item => item.dataset.decisionId === {json.dumps(decision_answer['id'])}); card?.querySelector('[data-action=\\\"decision-answer\\\"][data-decision-option=\\\"approve\\\"]')?.click(); }})()")
        wait_for(
            lambda: next(
                (item for item in http_json(f"{base}/api/v1/projects/{project_id}/decisions", token=token)[1]["decisions"] if item["id"] == decision_answer["id"]),
                {},
            ).get("status") == "answered",
            description="Needs You answer submitted through Chrome",
        )
        decision_requests = json.loads(devtools.evaluate("JSON.stringify(window.__agentdDecisionFetches)") or "[]")
        answer_requests = [item for item in decision_requests if "/answer" in item.get("url", "")]
        assert answer_requests, decision_requests
        answer_body = json.loads(answer_requests[-1]["body"])
        assert answer_body["expected_version"] == decision_answer["version"]
        assert answer_body["request_id"]
        duplicate = devtools.evaluate(
            f"fetch('/api/v1/decisions/{decision_answer['id']}/answer', {{method: 'POST', headers: {{'content-type': 'application/json', 'authorization': 'Bearer ' + JSON.parse(localStorage.getItem('agentd.web.hosts.v1') || '[]').find(item => item.id === 'local').token}}, body: {json.dumps(json.dumps({**answer_body, 'answer': 'approve'}))}}}).then(async response => ({{status: response.status, body: await response.json()}}))"
        )
        assert duplicate["status"] == 200, duplicate
        assert duplicate["body"]["decision"]["status"] == "answered"
        assert duplicate["body"]["decision"]["answer"] == "approve"
        devtools.evaluate("window.__agentdWorktreeFetches = []; window.__agentdOriginalFetch = window.fetch; window.fetch = (input, init = {}) => { const url = String(input); if (url.includes('/api/v1/projects/') && url.includes('/worktrees')) { window.__agentdWorktreeFetches.push({url, body: init.body || ''}); } return window.__agentdOriginalFetch(input, init); }")
        devtools.evaluate("(() => { const form = document.querySelector('#worktree-form'); document.querySelector('#new-worktree-button').click(); form.querySelector('input[name=branch]').value = 'e2e-operation-retry'; form.querySelector('input[name=base_ref]').value = 'missing-e2e-ref'; form.dispatchEvent(new SubmitEvent('submit', {bubbles: true, cancelable: true, submitter: form.querySelector('button[type=submit]')})); })()")
        wait_for(
            lambda: "操作进度" in (devtools.evaluate("document.querySelector('#project-collaboration-cards')?.textContent || ''") or "")
            and devtools.evaluate("document.querySelectorAll('#project-collaboration-cards .collaboration-card-operation').length") >= 1,
            description="operation progress card rendered in project group chat",
        )
        wait_for(
            lambda: devtools.evaluate("Boolean(document.querySelector('[data-action=retry-collaboration-operation]'))"),
            description="safe operation retry entry rendered",
        )
        operation_card_count = devtools.evaluate("document.querySelectorAll('#project-collaboration-cards .collaboration-card-operation').length")
        devtools.evaluate("document.querySelector('[data-action=retry-collaboration-operation]').click()")
        wait_for(
            lambda: devtools.evaluate("window.__agentdWorktreeFetches.length >= 2"),
            description="operation retry request sent",
        )
        retry_request_ids = devtools.evaluate("JSON.stringify(window.__agentdWorktreeFetches.slice(-2).map(item => { try { return JSON.parse(item.body).request_id; } catch (_) { return ''; } }))")
        retry_request_ids = json.loads(retry_request_ids)
        assert retry_request_ids[0] and retry_request_ids[0] == retry_request_ids[1], retry_request_ids
        assert devtools.evaluate("document.querySelectorAll('#project-collaboration-cards .collaboration-card-operation').length") == operation_card_count
        wait_for(
            lambda: devtools.evaluate("Boolean(document.querySelector('[data-action=retry-collaboration-operation]')) && !document.querySelector('[data-action=retry-collaboration-operation]').disabled"),
            description="operation retry settles",
        )
        failed_task_id_json = json.dumps(failed_task["id"])
        wait_for(
            lambda: "失败任务一键重试浏览器测试" in (devtools.evaluate("document.querySelector('#tasks-list').textContent") or ""),
            description="failed task rendered in Web UI",
        )
        devtools.evaluate(f"document.querySelector('[data-action=\\\"retry-task\\\"][data-id={failed_task_id_json}]')?.click()")
        wait_for(
            lambda: next(
                (item for item in http_json(f"{base}/api/v1/snapshot", token=token)[1]["tasks"] if item["id"] == failed_task["id"]),
                {},
            ).get("status") == "ready",
            description="failed task retry returns task to ready",
        )
        wait_for(
            lambda: "任务已重置为 ready" in (devtools.evaluate("document.querySelector('#notice').textContent") or ""),
            description="failed task retry notice rendered",
        )
        run_id_json = json.dumps(run_id)
        devtools.evaluate(f"document.querySelector('[data-action=\\\"mcp-config\\\"][data-id={run_id_json}]')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#mcp-config-dialog').open")
            and devtools.evaluate("document.querySelector('#mcp-config-command').textContent") == "agentd mcp --project-id " + project_id + " --role worker --bot-id " + bot_id + " --scope project:read project:write task:write run:control",
            description="Run MCP config rendered in Web UI",
        )
        assert devtools.evaluate("document.querySelector('#mcp-config-role').textContent") == "worker"
        assert "project:read" in (devtools.evaluate("document.querySelector('#mcp-config-scopes').textContent") or "")
        devtools.evaluate("document.querySelector('#mcp-config-close-button').click()")
        wait_for(
            lambda: not bool(devtools.evaluate("document.querySelector('#mcp-config-dialog').open")),
            description="Run MCP config dialog closes",
        )
        devtools.evaluate("document.dispatchEvent(new KeyboardEvent('keydown', {key: 'k', ctrlKey: true, bubbles: true}))")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#command-palette-dialog').open")
            and "Browser E2E" in (devtools.evaluate("document.querySelector('#command-palette-list').textContent") or ""),
            description="Ctrl+K command palette opens with current Host projects",
        )
        devtools.evaluate("const input = document.querySelector('#command-palette-input'); input.value = '群聊'; input.dispatchEvent(new Event('input', {bubbles: true}))")
        wait_for(
            lambda: "群聊" in (devtools.evaluate("document.querySelector('#command-palette-list').textContent") or ""),
            description="command palette fuzzy search finds group chat panel",
        )
        devtools.evaluate("document.dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', bubbles: true}))")
        wait_for(
            lambda: not bool(devtools.evaluate("document.querySelector('#command-palette-dialog').open")),
            description="command palette Enter executes selected panel",
        )
        devtools.evaluate(f"document.querySelector('[data-mention-bot-id={json.dumps(bot_id)}]').click()")
        assert devtools.evaluate("document.querySelector('#project-message-recipient').value") == bot_id
        assert devtools.evaluate("document.querySelector('#project-message-body').value") == "@E2E worker "
        devtools.evaluate(f"document.querySelector('#project-message-task-filter').value = {json.dumps(task['id'])}; document.querySelector('#project-message-body').value = '@E2E worker <img src=x onerror=alert(1)> browser project group message'; document.querySelector('#project-message-form').requestSubmit()")
        wait_for(
            lambda: "browser project group message" in (devtools.evaluate("document.querySelector('#project-messages-list').textContent") or ""),
            description="project group message sent through Web UI",
        )
        wait_for(
            lambda: devtools.evaluate("document.querySelectorAll('#project-messages-list .project-message-mention').length") >= 1,
            description="project group @Bot mention highlighted safely",
        )
        assert devtools.evaluate("document.querySelector('#project-messages-list .project-message-mention').textContent") == '@E2E worker'
        assert devtools.evaluate("document.querySelector('#project-messages-list .project-message-mention').innerHTML") == '@E2E worker'
        assert devtools.evaluate("[...document.querySelectorAll('#project-messages-list .project-message-body')].some(item => item.textContent.includes('<img src=x onerror=alert(1)>'))") is True
        assert devtools.evaluate("document.querySelector('#project-messages-list .project-message-body img')") is None
        dependency_target_json = json.dumps(dependency_target["id"])
        dependency_prerequisite_json = json.dumps(dependency_prerequisite["id"])
        devtools.evaluate(f"""(() => {{
            const target = {dependency_target_json};
            const prerequisite = {dependency_prerequisite_json};
            const select = document.querySelector('#task-dependency-' + target);
            select.value = prerequisite;
            document.querySelector('[data-action=\"add-dependency\"][data-id=\"' + target + '\"]').click();
        }})()""")
        wait_for(
            lambda: "Dependency prerequisite browser test" in (devtools.evaluate(f"document.querySelector('[data-task-id=\\\"{dependency_target['id']}\\\"]')?.textContent || ''") or ""),
            description="task dependency rendered in Web UI",
        )
        assignment_target_json = json.dumps(dependency_target["id"])
        devtools.evaluate(f"""(() => {{
            const select = document.querySelector('#task-assignee-' + {assignment_target_json});
            select.value = {json.dumps(bot_id)};
            select.dispatchEvent(new Event('change', {{bubbles: true}}));
        }})()""")
        wait_for(
            lambda: next((item for item in http_json(f"{base}/api/v1/snapshot", token=token)[1]["tasks"] if item["id"] == dependency_target["id"]), {}).get("assignee_bot_id") == bot_id,
            description="task Worker Bot assignment through Web UI",
        )
        assert devtools.evaluate("document.querySelector('#coordinator-auto-worktree').checked") is True
        devtools.evaluate("document.querySelector('#coordinator-base-branch').value = 'main'; document.querySelector('#coordinator-base-branch').dispatchEvent(new Event('input', {bubbles: true})); document.querySelector('#coordinator-schedule-button').click()")
        wait_for(
            lambda: next((item for item in http_json(f"{base}/api/v1/snapshot", token=token)[1]["tasks"] if item["id"] == schedule_task["id"]), {}).get("status") == "dispatching",
            description="Coordinator schedules ready task through Web UI",
        )
        scheduled_run = wait_for(
            lambda: next((item for item in http_json(f"{base}/api/v1/snapshot", token=token)[1]["runs"] if item["task_id"] == schedule_task["id"] and item.get("worktree_path")), None),
            description="Coordinator schedule binds a managed Worktree",
        )
        scheduled_worktree = wait_for(
            lambda: next((item for item in http_json(f"{base}/api/v1/snapshot", token=token)[1]["worktrees"] if item.get("task_id") == schedule_task["id"]), None),
            description="Coordinator schedule creates a managed Worktree record",
        )
        assert scheduled_run["worktree_path"] == scheduled_worktree["path"], (scheduled_run, scheduled_worktree)
        assert scheduled_worktree["branch"].startswith("agentd/"), scheduled_worktree
        assert scheduled_worktree["status"] == "ready", scheduled_worktree
        wait_for(
            lambda: "已调度" in (devtools.evaluate("document.querySelector('#coordinator-schedule-summary').textContent") or ""),
            description="Coordinator schedule result summary rendered",
        )
        wait_for(
            lambda: scheduled_worktree["branch"] in (devtools.evaluate("document.querySelector('#coordinator-schedule-summary').textContent") or ""),
            description="Coordinator schedule summary includes Worktree branch",
        )
        bot_id_json = json.dumps(bot_id)
        devtools.evaluate(f"document.querySelector('[data-action=\\\"bot-memory\\\"][data-id={bot_id_json}]')?.click()")
        wait_for(
            lambda: devtools.evaluate("!document.querySelector('#bot-memory-panel').hidden")
            and devtools.evaluate("document.querySelector('#bot-memory-bot-label').textContent") == "E2E worker"
            and devtools.evaluate("!document.querySelector('#bot-soul-save-button').disabled"),
            description="Bot soul and memory panel rendered",
        )
        devtools.evaluate("document.querySelector('[data-soul-template=coordinator]').click()")
        assert devtools.evaluate("document.querySelector('#bot-soul-editor').value.startsWith('# Coordinator Soul')") is True
        devtools.evaluate("document.querySelector('#bot-soul-editor').value = '# E2E Soul\\nBe precise'; document.querySelector('#bot-soul-save-button').click()")
        wait_for(
            lambda: http_json(f"{base}/api/v1/bots/{bot_id}/soul", token=token)[1]["soul_markdown"] == "# E2E Soul\nBe precise",
            description="Bot soul saved through Web UI",
        )
        wait_for(
            lambda: devtools.evaluate("!document.querySelector('#bot-memory-fact-form button[type=submit]').disabled") is True,
            description="Bot memory fact form enabled",
        )
        devtools.evaluate("document.querySelector('#bot-memory-fact-input').value = 'browser remembered this fact'; document.querySelector('#bot-memory-fact-form button[type=submit]').click()")
        wait_for(
            lambda: "browser remembered this fact" in http_json(f"{base}/api/v1/bots/{bot_id}/memory", token=token)[1]["memory_markdown"],
            description="Bot memory fact appended through Web UI",
        )
        devtools.evaluate("document.querySelector('#bot-memory-note-topic').value = 'architecture'; document.querySelector('#bot-memory-note-topic').dispatchEvent(new Event('input', {bubbles: true})); document.querySelector('#bot-memory-note-editor').value = 'browser architecture note'; document.querySelector('#bot-memory-note-save-button').click()")
        wait_for(
            lambda: http_json(f"{base}/api/v1/bots/{bot_id}/memory/notes/architecture", token=token)[1]["note"]["content"] == "browser architecture note",
            description="Bot memory note saved through Web UI",
        )
        devtools.evaluate("document.querySelector('#bot-memory-search-input').value = 'architecture note'; document.querySelector('#bot-memory-search-form').requestSubmit()")
        wait_for(
            lambda: "browser architecture note" in (devtools.evaluate("document.querySelector('#bot-memory-search-results').textContent") or ""),
            description="Bot memory note keyword search hit",
        )
        task_filter_text = devtools.evaluate("document.querySelector('#task-status-filters').textContent") or ""
        live_tasks = [item for item in http_json(f"{base}/api/v1/snapshot", token=token)[1]["tasks"] if item["project_id"] == project_id]
        expected_filter_counts = {
            '全部': len(live_tasks),
            '待办 Backlog+Ready': sum(item["status"] in {"backlog", "ready"} for item in live_tasks),
            '进行中 Dispatching+Running+WaitingUser': sum(item["status"] in {"dispatching", "running", "waiting_user"} for item in live_tasks),
            '待审阅 Review': sum(item["status"] == "review" for item in live_tasks),
            '异常 Failed': sum(item["status"] == "failed" for item in live_tasks),
            '已完成 Completed': sum(item["status"] in {"completed", "archived"} for item in live_tasks),
        }
        for label, count in expected_filter_counts.items():
            assert f"{label} {count}" in task_filter_text, (label, count, task_filter_text)
        devtools.evaluate("document.querySelector('#task-status-filters [data-task-status-filter=review]').click()")
        wait_for(
            lambda: policy_task["id"] in (json.loads(devtools.evaluate("JSON.stringify([...document.querySelectorAll('#tasks-list > [data-task-id]')].map(item => item.dataset.taskId))")) or [])
            and devtools.evaluate("[...document.querySelectorAll('#tasks-list > [data-task-id] .task-status')].every(item => item.textContent === 'review')") is True,
            description="task status shortcut filters review tasks",
        )
        devtools.evaluate("document.querySelector('#task-status-filters [data-task-status-filter=all]').click()")
        devtools.evaluate("document.querySelector('#compact-mode-toggle').click()")
        assert devtools.evaluate("document.body.classList.contains('compact-mode')") is True
        assert devtools.evaluate("localStorage.getItem('agentd.web.compact_mode.v1')") == 'true'
        devtools.evaluate("document.querySelector('#compact-mode-toggle').click()")
        assert devtools.evaluate("document.body.classList.contains('compact-mode')") is False
        task_link_selector = f"#project-messages-list .project-message-task-link[data-task-id=\"{task['id']}\"]"
        devtools.evaluate(f"document.querySelector({json.dumps(task_link_selector)})?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#project-message-task-filter').value") == task["id"],
            description="project message task label filters group context",
        )
        devtools.evaluate("document.querySelector('#project-message-task-filter').value = ''; document.querySelector('#project-message-task-filter').dispatchEvent(new Event('change', {bubbles: true}))")
        wait_for(
            lambda: "browser project group message" in (devtools.evaluate("document.querySelector('#project-messages-list').textContent") or ""),
            description="project group message filter resets",
        )
        devtools.evaluate("document.querySelector('#project-tools-panel').open = true")
        wait_for(
            lambda: "task.list" in (devtools.evaluate("document.querySelector('#project-tools-list').textContent") or ""),
            description="project control tools rendered in Web UI",
        )
        tools_text = devtools.evaluate("document.querySelector('#project-tools-list').textContent") or ""
        assert "task.list" in tools_text, tools_text
        assert "所需 scope" in tools_text, tools_text
        assert "高权限" in tools_text, tools_text
        devtools.evaluate("document.querySelector('#project-merge-policy').value = 'auto_after_review'; document.querySelector('#project-policy-save-button').click()")
        wait_for(
            lambda: next((item for item in http_json(f"{base}/api/v1/snapshot", token=token)[1]["projects"] if item["id"] == project_id), {}).get("merge_policy") == "auto_after_review",
            description="project default merge policy saved through Web UI",
        )
        policy_task_id = policy_task["id"]
        wait_for(
            lambda: devtools.evaluate(f"document.querySelector('[data-task-policy={json.dumps(policy_task_id)}]') !== null") is True,
            description="proposed delivery task rendered in Web UI",
        )
        policy_id_json = json.dumps(policy_task_id)
        devtools.evaluate(f"document.querySelector('[data-task-policy={policy_id_json}]').value = 'coordinator_decides'; document.querySelector('[data-task-policy={policy_id_json}]').dispatchEvent(new Event('change', {{bubbles: true}}))")
        wait_for(
            lambda: next((item for item in http_json(f"{base}/api/v1/snapshot", token=token)[1]["tasks"] if item["id"] == policy_task_id), {}).get("merge_policy_override") == "coordinator_decides",
            description="task merge policy override saved through Web UI",
        )
        wait_for(
            lambda: devtools.evaluate(f"document.querySelector('[data-merge-policy={policy_id_json}]')?.value") == "coordinator_decides",
            description="task merge policy override refreshed in Web UI",
        )
        devtools.evaluate(f"""(() => {{
            const taskId = {policy_id_json};
            const policy = document.querySelector('[data-merge-policy=\"' + taskId + '\"]');
            document.querySelector('[data-merge-condition=\"coordinator_recommends_approval\"][data-merge-task-id=\"' + taskId + '\"]').checked = true;
            document.querySelector('[data-merge-condition=\"apply_if_approved\"][data-merge-task-id=\"' + taskId + '\"]').checked = true;
            document.querySelector('[data-action=\"evaluate-delivery\"][data-id=\"' + taskId + '\"]').click();
        }})()""")
        wait_for(
            lambda: next(
                (item for item in http_json(f"{base}/api/v1/snapshot", token=token)[1]["tasks"] if item["id"] == policy_task_id),
                {},
            ).get("delivery_status") == "approved",
            description="delivery policy evaluation atomically approves task",
        )
        wait_for(
            lambda: "approved" in (devtools.evaluate(f"document.querySelector('[data-task-id=\"{policy_task_id}\"]')?.textContent || ''") or ""),
            description="approved delivery status refreshed in Web UI",
        )
        devtools.evaluate("document.querySelector('[data-action=\"worktree-diff\"]')?.click()")
        wait_for(
            lambda: devtools.evaluate("!document.querySelector('#worktree-diff-panel').hidden")
            and "README.md" in (devtools.evaluate("document.querySelector('#worktree-diff-files').textContent") or "")
            and "worktree browser change" in (devtools.evaluate("document.querySelector('#worktree-diff-patch').textContent") or ""),
            description="worktree diff rendered in Web UI",
        )
        diff_text = devtools.evaluate("document.querySelector('#worktree-diff-patch').textContent")
        assert "worktree browser change" in diff_text, diff_text
        assert "README.md" in (devtools.evaluate("document.querySelector('#worktree-diff-files').textContent") or "")
        wait_for(
            lambda: devtools.evaluate("document.querySelectorAll('#adapter-probe-list [data-adapter-kind]').length") == 5
            and devtools.evaluate("document.querySelector('#adapter-panel').dataset.hostId") == "local",
            description="local Host adapter probe rendered",
        )
        local_probe_host = devtools.evaluate("document.querySelector('#adapter-panel').dataset.hostId")
        local_probe_kinds = devtools.evaluate("JSON.stringify([...document.querySelectorAll('#adapter-probe-list [data-adapter-kind]')].map(item => item.dataset.adapterKind))")
        assert local_probe_host == "local", local_probe_host
        assert json.loads(local_probe_kinds) == ["codex", "claude", "open_code", "agy", "custom"], local_probe_kinds
        devtools.evaluate("document.querySelector('#adapter-full-probe-button').click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#adapter-panel').dataset.hostId") == local_probe_host
            and "已加载" in (devtools.evaluate("document.querySelector('#adapter-probe-state').textContent") or ""),
            description="local full adapter probe refresh",
        )
        wizard_run_id_json = json.dumps(wizard_run_id)
        wait_for(
            lambda: devtools.evaluate(
                f"Boolean(document.querySelector('[data-action=\\\"launch-wizard\\\"][data-id={wizard_run_id_json}]'))"
            ) is True,
            description="launch wizard action rendered",
        )
        devtools.evaluate(
            "window.__wizardBodies=[]; window.__wizardFetch=window.fetch; window.fetch=(...args)=>{const url=String(args[0]); if(url.includes('/start-agent')||url.includes('/restart')){try{window.__wizardBodies.push(JSON.parse(args[1]?.body||'{}'));}catch(_){}} return window.__wizardFetch(...args)}"
        )
        devtools.evaluate(f"document.querySelector('[data-action=\\\"launch-wizard\\\"][data-id={wizard_run_id_json}]').click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#launch-wizard-dialog').open") is True,
            description="launch wizard opens",
        )
        assert devtools.evaluate("document.querySelector('#launch-wizard-auto-attach-mcp').checked") is False
        wizard_dialog_text = devtools.evaluate("document.querySelector('#launch-wizard-dialog').textContent") or ""
        assert token not in wizard_dialog_text
        devtools.evaluate("const model=document.querySelector('#launch-wizard-model'); model.value='o4-mini'; model.dispatchEvent(new Event('change',{bubbles:true})); const command=document.querySelector('#launch-wizard-command-override'); command.value='/bin/echo'; command.dispatchEvent(new Event('input',{bubbles:true}));")
        wait_for(
            lambda: devtools.evaluate("!document.querySelector('#launch-wizard-submit-button').disabled") is True,
            description="launch wizard readiness passes with command override",
        )
        devtools.evaluate("document.querySelector('#launch-wizard-submit-button').click()")
        wait_for(
            lambda: int(devtools.evaluate("window.__wizardBodies.length") or 0) >= 1,
            description="launch wizard sends start-agent request",
        )
        wizard_body = devtools.evaluate("JSON.stringify(window.__wizardBodies[0])")
        assert json.loads(wizard_body)["model"] == "o4-mini", wizard_body
        assert json.loads(wizard_body)["auto_attach_mcp"] is False, wizard_body
        assert token not in wizard_body
        wait_for(
            lambda: "Run 已启动" in (devtools.evaluate("document.querySelector('#launch-wizard-result').textContent") or ""),
            description="launch wizard success result",
        )
        failure_run_id_json = json.dumps(wizard_failure_run_id)
        wait_for(
            lambda: devtools.evaluate(
                f"Boolean(document.querySelector('[data-action=\\\"launch-wizard\\\"][data-id={failure_run_id_json}]'))"
            ) is True,
            description="launch wizard retry fixture rendered",
        )
        devtools.evaluate(f"document.querySelector('[data-action=\\\"launch-wizard\\\"][data-id={failure_run_id_json}]').click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#launch-wizard-dialog').open") is True,
            description="failure launch wizard opens",
        )
        devtools.evaluate("(() => { const command=document.querySelector('#launch-wizard-command-override'); command.value='/path/that/does/not/exist'; command.dispatchEvent(new Event('input',{bubbles:true})); document.querySelector('#launch-wizard-submit-button').click(); })()")
        wait_for(
            lambda: devtools.evaluate("!document.querySelector('#launch-wizard-error').hidden") is True,
            description="launch wizard failure result",
        )
        assert devtools.evaluate("!document.querySelector('#launch-wizard-retry-button').hidden") is True
        devtools.evaluate("document.querySelector('#launch-wizard-retry-button').click()")
        wait_for(
            lambda: int(devtools.evaluate("window.__wizardBodies.length") or 0) >= 2,
            description="launch wizard failure retry request",
        )
        devtools.evaluate("document.querySelector('#launch-wizard-close-button').click()")
        wait_for(
            lambda: not bool(devtools.evaluate("document.querySelector('#launch-wizard-dialog').open")),
            description="launch wizard closes",
        )
        page_text = devtools.evaluate("document.body.textContent") or ""
        assert "E2E worker" in page_text
        assert "Chat browser test" in page_text
        wait_for(
            lambda: "README.md" in (devtools.evaluate("document.querySelector('#files-list').textContent") or ""),
            description="project file list",
        )
        devtools.evaluate("[...document.querySelectorAll('#files-list [data-file-kind=file]')].find(item => item.dataset.filePath === 'README.md')?.click()")
        wait_for(
            lambda: "browser file" in (devtools.evaluate("document.querySelector('#file-editor').value") or ""),
            description="project file editor",
        )
        devtools.evaluate("document.querySelector('#file-editor').value = 'browser file updated\\n'; document.querySelector('#file-save-button').click()")
        wait_for(
            lambda: http_json(f"{base}/api/v1/projects/{project_id}/files/README.md", token=token)[1]["content"] == "browser file updated\n",
            description="project file save",
        )
        http_json(f"{base}/api/v1/projects/{project_id}/files/README.md", "PUT", {
            "content": "remote concurrent change\n",
        }, token)
        devtools.evaluate("document.querySelector('#file-editor').value = 'stale browser edit\\n'; document.querySelector('#file-save-button').click()")
        wait_for(
            lambda: http_json(f"{base}/api/v1/projects/{project_id}/files/README.md", token=token)[1]["content"] == "remote concurrent change\n",
            description="file conflict preserves concurrent content",
        )
        devtools.evaluate("window.prompt = () => 'created-by-ui.txt'; document.querySelector('#file-new-button').click()")
        wait_for(
            lambda: "created-by-ui.txt" in (devtools.evaluate("document.querySelector('#files-list').textContent") or ""),
            description="file creation through UI",
        )
        devtools.evaluate("window.confirm = () => true; document.querySelector('#file-delete-button').click()")
        wait_for(
            lambda: "created-by-ui.txt" not in (devtools.evaluate("document.querySelector('#files-list').textContent") or ""),
            description="file deletion through UI",
        )
        devtools.evaluate("window.prompt = () => 'ui-directory'; document.querySelector('#directory-new-button').click()")
        wait_for(
            lambda: "ui-directory" in (devtools.evaluate("document.querySelector('#files-list').textContent") or ""),
            description="directory creation through UI",
        )
        devtools.evaluate("[...document.querySelectorAll('#files-list [data-file-kind=directory]')].find(item => item.dataset.filePath === 'ui-directory')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#files-path').value") == "ui-directory",
            description="directory navigation through UI",
        )
        for file_name in ("batch-a.txt", "batch-b.txt"):
            devtools.evaluate(f"window.prompt = () => {json.dumps(file_name)}; document.querySelector('#file-new-button').click()")
            wait_for(
                lambda file_name=file_name: file_name in (devtools.evaluate("document.querySelector('#files-list').textContent") or ""),
                description=f"batch file {file_name} creation through UI",
            )
        for directory_name in ("copy-target", "move-target"):
            devtools.evaluate(f"window.prompt = () => {json.dumps(directory_name)}; document.querySelector('#directory-new-button').click()")
            wait_for(
                lambda directory_name=directory_name: directory_name in (devtools.evaluate("document.querySelector('#files-list').textContent") or ""),
                description=f"batch {directory_name} directory creation through UI",
            )
        devtools.evaluate("[...document.querySelectorAll('#files-list [data-file-select]')].forEach(input => { if (!input.checked) input.click(); })")
        wait_for(
            lambda: devtools.evaluate("!document.querySelector('#files-batch-delete-button').disabled") is True,
            description="batch delete selection",
        )
        devtools.evaluate("window.prompt = () => 'copy-target'; window.confirm = () => true; document.querySelector('#files-batch-copy-button').click()")
        wait_for(
            lambda: "文件已批量复制" in (devtools.evaluate("document.querySelector('#notice').textContent") or ""),
            description="batch file copy through UI",
        )
        devtools.evaluate("[...document.querySelectorAll('#files-list [data-file-kind=directory]')].find(item => item.dataset.filePath === 'ui-directory/copy-target')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#files-path').value") == "ui-directory/copy-target",
            description="copied files rendered in target directory",
        )
        wait_for(
            lambda: all(file_name in (devtools.evaluate("document.querySelector('#files-list').textContent") or "") for file_name in ("batch-a.txt", "batch-b.txt")),
            description="copied files rendered in target directory",
        )
        devtools.evaluate("document.querySelector('#files-list [data-file-kind=directory][data-file-path=' + JSON.stringify('ui-directory') + ']')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#files-path').value") == "ui-directory",
            description="return to source directory after copy",
        )
        devtools.evaluate("[...document.querySelectorAll('#files-list [data-file-select]')].forEach(input => { if (!input.checked) input.click(); })")
        move_selection_state = devtools.evaluate("JSON.stringify({path: document.querySelector('#files-path').value, files: [...document.querySelectorAll('#files-list [data-file-select]')].map(input => ({path: input.dataset.fileSelect, checked: input.checked})), disabled: document.querySelector('#files-batch-move-button')?.disabled})")
        assert devtools.evaluate("document.querySelectorAll('#files-list [data-file-select]').length") == 2, move_selection_state
        wait_for(
            lambda: devtools.evaluate("!document.querySelector('#files-batch-move-button').disabled") is True,
            description="batch move selection",
        )
        devtools.evaluate("window.prompt = () => 'move-target'; window.confirm = () => true; document.querySelector('#files-batch-move-button').click()")
        wait_for(
            lambda: any(message in (devtools.evaluate("document.querySelector('#notice').textContent") or "") for message in ("文件已批量移动", "批量移动失败")),
            description="batch file move through UI",
        )
        assert "批量移动失败" not in (devtools.evaluate("document.querySelector('#notice').textContent") or "")
        wait_for(
            lambda: "batch-a.txt" not in (devtools.evaluate("document.querySelector('#files-list').textContent") or "") and "batch-b.txt" not in (devtools.evaluate("document.querySelector('#files-list').textContent") or ""),
            description="moved files leave source directory",
        )
        devtools.evaluate("[...document.querySelectorAll('#files-list [data-file-kind=directory]')].find(item => item.dataset.filePath === 'ui-directory/move-target')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#files-path').value") == "ui-directory/move-target",
            description="moved files rendered in target directory",
        )
        wait_for(
            lambda: all(file_name in (devtools.evaluate("document.querySelector('#files-list').textContent") or "") for file_name in ("batch-a.txt", "batch-b.txt")),
            description="moved files rendered in target directory",
        )
        devtools.evaluate("document.querySelector('#files-list [data-file-kind=directory][data-file-path=' + JSON.stringify('ui-directory') + ']')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#files-path').value") == "ui-directory",
            description="return to source directory after move",
        )
        devtools.evaluate("[...document.querySelectorAll('#files-list [data-file-kind=directory]')].find(item => item.dataset.filePath === 'ui-directory/copy-target')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#files-path').value") == "ui-directory/copy-target",
            description="copied files available for batch cleanup",
        )
        wait_for(
            lambda: all(file_name in (devtools.evaluate("document.querySelector('#files-list').textContent") or "") for file_name in ("batch-a.txt", "batch-b.txt")),
            description="copied files available for batch cleanup",
        )
        devtools.evaluate("[...document.querySelectorAll('#files-list [data-file-select]')].forEach(input => { if (!input.checked) input.click(); })")
        devtools.evaluate("window.confirm = () => true; document.querySelector('#files-batch-delete-button').click()")
        wait_for(
            lambda: "batch-a.txt" not in (devtools.evaluate("document.querySelector('#files-list').textContent") or "") and "batch-b.txt" not in (devtools.evaluate("document.querySelector('#files-list').textContent") or ""),
            description="batch copied file deletion through UI",
        )
        devtools.evaluate("document.querySelector('#files-list [data-file-kind=directory][data-file-path=' + JSON.stringify('ui-directory') + ']')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#files-path').value") == "ui-directory",
            description="return to directory after copied file cleanup",
        )
        devtools.evaluate("document.querySelector('#files-list [data-file-kind=directory][data-file-path=' + JSON.stringify('') + ']')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#files-path').value") == "",
            description="return to project root after batch operation",
        )
        wait_for(
            lambda: devtools.evaluate("document.querySelector('.run-unread')?.textContent || ''"),
            description="Run unread badge",
        )
        badge = devtools.evaluate("document.querySelector('.run-unread')?.textContent || ''")
        assert badge.startswith("未读 "), badge

        devtools.evaluate("document.querySelector('.add-host').open = true")
        devtools.evaluate(f"""(() => {{
            const form = document.querySelector('#host-form');
            form.querySelector('input[name=name]').value = 'Remote Readonly';
            form.querySelector('input[name=url]').value = {json.dumps(remote_readonly_pair['invitation'])};
            form.dispatchEvent(new SubmitEvent('submit', {{bubbles: true, cancelable: true, submitter: form.querySelector('button[type=submit]')}}));
        }})()""")
        wait_for(
            lambda: "Remote Readonly" in (devtools.evaluate("document.querySelector('#host-list').textContent") or ""),
            description="remote readonly host added through pairing UI",
        )
        devtools.evaluate("(() => { const select = document.querySelector('#host-select'); const option = [...select.options].find(item => item.textContent === 'Remote Readonly'); if (option) { select.value = option.value; select.dispatchEvent(new Event('change', {bubbles: true})); } })()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#project-name').textContent") == "Remote Readonly E2E",
            description="remote readonly host switch",
        )
        assert devtools.evaluate("document.querySelector('#bot-memory-panel').hidden") is True
        assert devtools.evaluate("document.querySelector('#bot-memory-search-input').value") == ""
        assert devtools.evaluate("document.querySelector('#bot-memory-note-topic').value") == ""
        assert devtools.evaluate("document.querySelector('#worktree-diff-panel').hidden") is True
        wait_for(
            lambda: devtools.evaluate("document.querySelectorAll('#adapter-probe-list [data-adapter-kind]').length") == 5
            and devtools.evaluate("document.querySelector('#adapter-panel').dataset.hostId") not in ("", local_probe_host),
            description="remote readonly Host adapter probe rendered",
        )
        readonly_probe_host = devtools.evaluate("document.querySelector('#adapter-panel').dataset.hostId")
        assert readonly_probe_host != local_probe_host, readonly_probe_host
        readonly_token = devtools.evaluate("JSON.parse(localStorage.getItem('agentd.web.hosts.v1')).find(host => host.name === 'Remote Readonly')?.token")
        assert readonly_token, "readonly browser token should be persisted after pairing"
        readonly_status = devtools.evaluate(
            f"fetch({json.dumps(remote_base + f'/api/v1/projects/{remote_readonly_project_id}/files/permission-probe.txt')}, {{method: 'PUT', headers: {{'Authorization': 'Bearer ' + {json.dumps(readonly_token)}, 'Content-Type': 'application/json'}}, body: JSON.stringify({{content: 'denied'}})}}).then(response => response.status)"
        )
        assert readonly_status == 403, readonly_status
        readonly_controls = devtools.evaluate("JSON.stringify({file: document.querySelector('#file-new-button').disabled, directory: document.querySelector('#directory-new-button').disabled, delete: document.querySelector('#files-batch-delete-button').disabled, copy: document.querySelector('#files-batch-copy-button').disabled, move: document.querySelector('#files-batch-move-button').disabled})")
        assert devtools.evaluate("document.querySelector('#file-new-button').disabled && document.querySelector('#directory-new-button').disabled && document.querySelector('#files-batch-delete-button').disabled && document.querySelector('#files-batch-copy-button').disabled && document.querySelector('#files-batch-move-button').disabled") is True, readonly_controls

        devtools.evaluate("document.querySelector('.add-host').open = true")
        devtools.evaluate(f"""(() => {{
            const form = document.querySelector('#host-form');
            form.querySelector('input[name=name]').value = 'Remote Host';
            form.querySelector('input[name=url]').value = {json.dumps(remote_ui_pair['invitation'])};
            form.dispatchEvent(new SubmitEvent('submit', {{bubbles: true, cancelable: true, submitter: form.querySelector('button[type=submit]')}}));
        }})()""")
        wait_for(
            lambda: "Remote Host" in (devtools.evaluate("document.querySelector('#host-list').textContent") or ""),
            description="remote host added through pairing UI",
        )
        wait_for(
            lambda: "Remote Browser E2E" in (devtools.evaluate("document.querySelector('#project-list').textContent") or ""),
            description="remote host project loaded",
        )
        devtools.evaluate("(() => { const select = document.querySelector('#host-select'); const option = [...select.options].find(item => item.textContent === 'Remote Host'); if (option) { select.value = option.value; select.dispatchEvent(new Event('change', {bubbles: true})); } })()")
        wait_for(
            lambda: "Remote Browser E2E" in (devtools.evaluate("document.querySelector('#project-list').textContent") or ""),
            description="read-write remote project list",
        )
        devtools.evaluate("[...document.querySelectorAll('#project-list [data-project-id]')].find(item => item.textContent.includes('Remote Browser E2E'))?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#project-name').textContent") == "Remote Browser E2E",
            description="remote host switch",
        )
        wait_for(
            lambda: devtools.evaluate("document.querySelectorAll('#adapter-probe-list [data-adapter-kind]').length") == 5
            and devtools.evaluate("document.querySelector('#adapter-panel').dataset.hostId") not in ("", local_probe_host, readonly_probe_host),
            description="second remote Host adapter probe rendered",
        )
        second_remote_probe_host = devtools.evaluate("document.querySelector('#adapter-panel').dataset.hostId")
        assert second_remote_probe_host not in (local_probe_host, readonly_probe_host), second_remote_probe_host
        devtools.evaluate("window.prompt = () => 'remote-permission-ok.txt'; document.querySelector('#file-new-button').click()")
        wait_for(
            lambda: "remote-permission-ok.txt" in (devtools.evaluate("document.querySelector('#files-list').textContent") or ""),
            description="read-write remote host permits file write",
        )
        devtools.evaluate("window.confirm = () => true; document.querySelector('#file-delete-button').click()")
        wait_for(
            lambda: "remote-permission-ok.txt" not in (devtools.evaluate("document.querySelector('#files-list').textContent") or ""),
            description="remote permission test cleanup",
        )
        remote_service.terminate()
        remote_service.wait(timeout=5)
        remote_service = None
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#connection-state').textContent") == "连接失败",
            timeout=20,
            description="remote host disconnect state",
        )
        remote_service = subprocess.Popen(
            [binary, "serve", "--bind", f"127.0.0.1:{remote_port}", "--data-dir", remote_data_dir],
            cwd=ROOT,
            env=remote_environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        wait_for(lambda: http_json(f"{remote_base}/api/v1/health")[0] == 200, description="remote agentd restart")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#connection-state').textContent") == "已连接",
            timeout=20,
            description="remote host reconnect state",
        )
        recovered_project = http_json(f"{remote_base}/api/v1/projects", "POST", {
            "name": "Remote Reconnected E2E",
            "root_path": recovered_project_dir,
        }, remote_token)[1]["project"]
        wait_for(
            lambda: "Remote Reconnected E2E" in (devtools.evaluate("document.querySelector('#project-list').textContent") or ""),
            timeout=8,
            description="remote event stream after reconnect",
        )
        devtools.evaluate("[...document.querySelectorAll('.host-item')].find(item => item.textContent.includes('Remote Host'))?.querySelector('[data-host-action=retry]')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#connection-state').textContent") == "已连接",
            description="remote host retry action",
        )
        remote_client_id = devtools.evaluate("JSON.parse(localStorage.getItem('agentd.web.hosts.v1')).find(host => host.name === 'Remote Host')?.clientId")
        remote_browser_token = devtools.evaluate("JSON.parse(localStorage.getItem('agentd.web.hosts.v1')).find(host => host.name === 'Remote Host')?.token")
        assert remote_client_id, "browser remote client id should be persisted after pairing"
        assert remote_browser_token, "browser remote token should be persisted after pairing"
        revoke_status, revoke_body = http_json(
            f"{remote_base}/api/v1/clients/{remote_client_id}/revoke",
            "POST",
            token=remote_token,
        )
        assert revoke_status == 204 and revoke_body is None
        revoked_status = devtools.evaluate(
            f"fetch({json.dumps(remote_base + '/api/v1/projects')}, {{headers: {{Authorization: 'Bearer ' + {json.dumps(remote_browser_token)}}}}}).then(response => response.status)"
        )
        assert revoked_status == 401, revoked_status
        devtools.evaluate("[...document.querySelectorAll('.host-item')].find(item => item.textContent.includes('Remote Host'))?.querySelector('[data-host-action=retry]')?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#connection-state').textContent") == "连接失败",
            timeout=15,
            description="remote browser credential revocation",
        )
        devtools.evaluate("window.confirm = () => true; [...document.querySelectorAll('.host-item')].find(item => item.textContent.includes('Remote Host'))?.querySelector('[data-host-action=remove]')?.click()")
        wait_for(
            lambda: "Remote Host" not in (devtools.evaluate("document.querySelector('#host-list').textContent") or ""),
            description="remote host removal action",
        )
        devtools.evaluate("[...document.querySelectorAll('.host-item')].find(item => item.textContent.includes('本机 Host'))?.click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#project-name').textContent") == "Browser E2E",
            description="local host switch back",
        )
        wait_for(
            lambda: devtools.evaluate("document.querySelectorAll('#adapter-probe-list [data-adapter-kind]').length") == 5
            and devtools.evaluate("document.querySelector('#adapter-panel').dataset.hostId") == local_probe_host,
            description="local Host adapter probe restored after switches",
        )
        # Reloading rebuilds the browser controller from the Host snapshot and
        # opens a fresh event stream. The cursor indicator must remain a valid
        # host sequence after this reconnect.
        devtools.evaluate("location.reload()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#project-name').textContent") == "Browser E2E",
            timeout=20,
            description="snapshot recovery after browser reload",
        )
        wait_for(
            lambda: str(devtools.evaluate("document.querySelector('#event-cursor').textContent") or "").startswith("序列 "),
            timeout=20,
            description="event cursor restored after browser reload",
        )

        devtools.evaluate(f"document.querySelector('[data-action=\\\"run-log\\\"][data-id={run_id_json}]')?.click()")
        wait_for(
            lambda: int(devtools.evaluate("document.querySelectorAll('#chat-messages .chat-message.agent').length") or 0) >= 50,
            description="chat history page",
        )
        assert devtools.evaluate(f"Boolean(document.querySelector('[data-action=\\\"terminal-run\\\"][data-id={run_id_json}]'))") is True
        devtools.evaluate(f"document.querySelector('[data-action=\\\"terminal-run\\\"][data-id={run_id_json}]').click()")
        wait_for(
            lambda: devtools.evaluate("document.querySelector('#terminal-state').textContent") == "已连接",
            description="terminal WebSocket connection",
        )
        wait_for(
            lambda: "[terminal ready]" in (devtools.evaluate("document.querySelector('#terminal-output').textContent") or ""),
            description="terminal ready event",
        )
        devtools.evaluate("document.querySelector('#terminal-log-button').click()")
        wait_for(
            lambda: "needle-42" in (devtools.evaluate("document.querySelector('#terminal-output').textContent") or ""),
            description="terminal history log",
        )
        live_message = "browser-live-message"
        http_json(f"{base}/api/v1/runs/{run_id}/messages", "POST", {
            "protocol": 1, "body": live_message,
        }, token)
        wait_for(
            lambda: live_message in (devtools.evaluate("document.querySelector('#chat-messages').textContent") or ""),
            description="live chat event",
        )
        assert devtools.evaluate("!document.querySelector('#chat-load-more').hidden") is True
        devtools.evaluate("document.querySelector('#chat-load-more').click()")
        wait_for(
            lambda: int(devtools.evaluate("document.querySelectorAll('#chat-messages .chat-message.agent').length") or 0) >= 55,
            description="older chat messages",
        )
        devtools.evaluate("document.querySelector('#chat-search-input').value='needle-42'; document.querySelector('#chat-search-button').click()")
        wait_for(
            lambda: "needle-42" in (devtools.evaluate("document.querySelector('#chat-messages').textContent") or ""),
            description="chat search result",
        )
        devtools.evaluate("document.querySelector('#chat-mark-read').click()")
        wait_for(
            lambda: not bool(devtools.evaluate("document.querySelector('.run-unread')")),
            description="Run unread badge cleared",
        )
        devtools.evaluate(f"""(() => {{
            document.querySelector('#new-project-button').click();
            const dialog = document.querySelector('#project-dialog');
            dialog.querySelector('input[name=name]').value = 'UI Created Project';
            dialog.querySelector('input[name=root_path]').value = {json.dumps(ui_project_dir)};
            dialog.querySelector('button[type=submit]').click();
        }})()""")
        wait_for(
            lambda: "UI Created Project" in (devtools.evaluate("document.querySelector('#project-list').textContent") or ""),
            description="project creation through UI",
        )
        document = devtools.command("DOM.getDocument", {"depth": -1})
        node = devtools.command("DOM.querySelector", {
            "nodeId": document["root"]["nodeId"],
            "selector": "#artifact-form input[type=file]",
        })
        devtools.command("DOM.setFileInputFiles", {"nodeId": node["nodeId"], "files": [artifact_path]})
        valid = devtools.evaluate("document.querySelector('#artifact-form').checkValidity() && document.querySelector('#artifact-form input[type=file]').files.length === 1")
        assert valid is True, valid
        devtools.evaluate("document.querySelector('#artifact-form').dispatchEvent(new SubmitEvent('submit', {bubbles: true, cancelable: true, submitter: document.querySelector('#artifact-form button[type=submit]')}))")
        wait_for(
            lambda: "attachment" in (devtools.evaluate("document.querySelector('#artifacts-list').textContent") or ""),
            description="artifact rendered in UI",
        )
        devtools.evaluate("window.prompt = () => 'browser-artifact.txt'; document.querySelector('[data-action=\\\"import-artifact\\\"]').click()")
        wait_for(
            lambda: "Artifact 已导入项目" in (devtools.evaluate("document.querySelector('#notice').textContent") or ""),
            description="artifact import through UI",
        )
        devtools.evaluate("window.confirm = () => true; document.querySelector('[data-action=\\\"delete-artifact\\\"]').click()")
        wait_for(
            lambda: "还没有 Artifact" in (devtools.evaluate("document.querySelector('#artifacts-list').textContent") or ""),
            description="artifact deletion through UI",
        )
        devtools.evaluate("const filter = document.querySelector('#event-filter'); filter.value = 'run'; filter.dispatchEvent(new Event('input', {bubbles: true}))")
        wait_for(
            lambda: int(devtools.evaluate("document.querySelectorAll('#events-list .event-row').length") or 0) > 0,
            description="event filter results",
        )
        devtools.evaluate("document.querySelector('#event-filter').value = ''; document.querySelector('#event-filter').dispatchEvent(new Event('input', {bubbles: true}))")
        if SCREENSHOT:
            screenshot = devtools.command("Page.captureScreenshot", {"format": "png", "captureBeyondViewport": True})
            with open(SCREENSHOT, "wb") as screenshot_file:
                screenshot_file.write(base64.b64decode(screenshot["data"]))
        print("browser E2E passed")
    finally:
        if devtools:
            devtools.close()
        if chrome:
            chrome.terminate()
            try:
                chrome.wait(timeout=5)
            except subprocess.TimeoutExpired:
                chrome.kill()
                chrome.wait(timeout=5)
        if service:
            service.terminate()
            try:
                service.wait(timeout=5)
            except subprocess.TimeoutExpired:
                service.kill()
                service.wait(timeout=5)
        if remote_service:
            remote_service.terminate()
            try:
                remote_service.wait(timeout=5)
            except subprocess.TimeoutExpired:
                remote_service.kill()
                remote_service.wait(timeout=5)
        shutil.rmtree(chrome_dir, ignore_errors=True)
        shutil.rmtree(data_dir, ignore_errors=True)
        shutil.rmtree(project_dir, ignore_errors=True)
        shutil.rmtree(os.path.join(os.path.dirname(project_dir), ".agentd-worktrees"), ignore_errors=True)
        shutil.rmtree(remote_data_dir, ignore_errors=True)
        shutil.rmtree(remote_project_dir, ignore_errors=True)
        shutil.rmtree(remote_readonly_project_dir, ignore_errors=True)
        shutil.rmtree(recovered_project_dir, ignore_errors=True)
        shutil.rmtree(ui_project_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
