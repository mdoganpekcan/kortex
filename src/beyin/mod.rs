//! Avenox Second Brain (Beyin V3) integration: CLI bridge, island panel,
//! and native non-browser Direct2D visualizer.

pub mod cli;
pub mod panel;
pub mod visualizer;

#[derive(Debug)]
pub enum News {
    Doctor(Result<cli::DoctorSummary, String>),
    Search(Result<Vec<cli::SearchHit>, String>),
    Recap(Result<Vec<cli::ReceiptItem>, String>),
    Action(Result<String, String>),
}
