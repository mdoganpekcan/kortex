//! Avenox Second Brain (Beyin V3) integration: CLI bridge, island panel,
//! and native non-browser Direct2D visualizer.

pub mod cli;
pub mod panel;
pub mod visualizer;
pub mod watch;

#[derive(Debug)]
pub enum News {
    Doctor(Result<cli::DoctorSummary, String>),
    Search(Result<Vec<cli::SearchHit>, String>),
    Recap(Result<Vec<cli::ReceiptItem>, String>),
    Tasks(Vec<cli::TaskItem>),
    Action(Result<String, String>),
}
