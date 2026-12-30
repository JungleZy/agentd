use super::*;

use agentd_domain::{AgentKind, TaskStatus};
use agentd_storage::Database;
use std::sync::Arc;

#[test]
fn coordinator_dispatches_assigned_ready_tasks_and_reports_blocked_tasks() {
    let database = Arc::new(Database::open_in_memory().expect("database opens"));
    let project = database
        .create_project("demo".to_string(), "/tmp/demo".to_string())
        .expect("project creates");
    let coordinator = database
        .create_bot(
            project.id,
            "coord".to_string(),
            "coordinator".to_string(),
            AgentKind::Codex,
            String::new(),
        )
        .expect("coordinator creates");
    let worker = database
        .create_bot(
            project.id,
            "worker".to_string(),
            "developer".to_string(),
            AgentKind::Custom,
            String::new(),
        )
        .expect("worker creates");
    let ready = database
        .create_task(
            project.id,
            "ready".to_string(),
            String::new(),
            Some(worker.id),
        )
        .expect("ready task creates");
    database
        .transition_task(ready.id, ready.version, TaskStatus::Ready)
        .expect("ready task transitions");
    let unassigned = database
        .create_task(project.id, "unassigned".to_string(), String::new(), None)
        .expect("unassigned task creates");
    database
        .transition_task(unassigned.id, unassigned.version, TaskStatus::Ready)
        .expect("unassigned task transitions");

    let result = CoordinatorScheduler::new(database.clone())
        .schedule_project(project.id, coordinator.id)
        .expect("project schedules");
    assert_eq!(result.dispatched.len(), 1);
    assert_eq!(result.dispatched[0].run.bot_id, worker.id);
    assert_eq!(result.dispatched[0].task.status, TaskStatus::Dispatching);
    assert_eq!(result.blocked.len(), 1);
    assert_eq!(result.blocked[0].task_id, unassigned.id);
}
