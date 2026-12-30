use super::*;

#[derive(Debug, serde::Serialize)]
pub(crate) struct RunOutputResponse {
    pub(crate) process_id: ProcessId,
    pub(crate) status: ProcessStatus,
    pub(crate) chunks: Vec<OutputChunk>,
}

pub(crate) async fn send_socket_json<T: Serialize>(socket: &mut WebSocket, value: &T) -> bool {
    let Ok(text) = serde_json::to_string(value) else {
        return false;
    };
    socket.send(Message::Text(text.into())).await.is_ok()
}
