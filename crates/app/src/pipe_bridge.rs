//! The bridge between the single-instance pipe and the iced update loop.
//!
//! One `--cli` invocation arrives on its own connection thread (see
//! [`crate::pipe_server`]) as a [`PipeRequest`]: the decoded request plus
//! the reply channel. The thread pushes it into the queue and waits for the
//! answer; the queue drains into [`crate::Message::PipeCommand`] on the iced
//! runtime, the reducer runs the command (on a worker when it blocks), and
//! the response travels back over the same reply channel. The connection
//! thread never touches VM or studio state: it only reads and writes its
//! socket.

use tokio::sync::mpsc;

use crate::pipe_proto::{Request, Response};

/// The reply half of one pipe request: the reducer sends the response the
/// connection thread writes back to the client. A receiver that hung up
/// (the client went away) is not an error: the command outcome stays
/// whatever it was, so callers ignore the send result.
pub(crate) type ReplySender = std::sync::mpsc::Sender<Response>;

/// One request handed from a connection thread to the update loop.
#[derive(Clone, Debug)]
pub(crate) struct PipeRequest {
    /// The decoded request; the reducer owns its validation and dispatch.
    pub(crate) request: Request,
    /// Where the reducer sends the response.
    pub(crate) reply: ReplySender,
}

/// The update loop's request stream as a boot task: every request arrives
/// as [`crate::Message::PipeCommand`], in the same queue as GUI actions.
pub(crate) fn pipe_task(
    requests: mpsc::UnboundedReceiver<PipeRequest>,
) -> iced::Task<crate::Message> {
    iced::Task::run(pipe_request_stream(requests), crate::Message::PipeCommand)
}

/// One item per pipe request, ending when every sender is gone (app
/// shutdown).
fn pipe_request_stream(
    requests: mpsc::UnboundedReceiver<PipeRequest>,
) -> impl iced::futures::Stream<Item = PipeRequest> + 'static {
    iced::futures::stream::unfold(requests, |mut requests| async move {
        let request = requests.recv().await?;
        Some((request, requests))
    })
}
