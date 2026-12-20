use serde::{Deserialize, Serialize};

use crate::model::{HistoryEntry, Message, PlayerSnapshot, QueueSnapshot, VizFrame};

/// Event stream pushed to UI and IPC subscribers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum Event {
    State(Box<PlayerSnapshot>),
    Queue(Box<QueueSnapshot>),
    Viz(VizFrame),
    History(Vec<HistoryEntry>),
    Message(Message),
}
