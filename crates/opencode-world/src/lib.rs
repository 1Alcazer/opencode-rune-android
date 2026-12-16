//! Transactional Reality engine (`"Every Step Is a Copy-on-Write World"`):
//!
//! - [`cas`]: BLAKE3 + Zstd content-addressed workspace snapshots with stat-cached incremental scans,
//!   atomic restoration, and structured diffs.
//! - [`proxy`]: Embedded HTTP Two-Phase Commit (2PC) outbound mutation staging proxy that buffers
//!   non-idempotent API mutations during speculative turns and commits only the winning branch.
//! - [`world`]: Full Copy-on-Write World timeline graph combining filesystem CoW manifests, SQLite/DB
//!   checkpoints, tool execution traces, 4-way concurrent speculative branching (promote winner,
//!   vaporize losers cleanly), and backward/forward time-travel debugging.

#![forbid(unsafe_code)]

pub mod cas;
pub mod proxy;
pub mod world;

pub use cas::{CasStore, DiffKind, FileEntry, WorldDiffEntry, WorkspaceManifest};
pub use proxy::{MutationPhase, StagingProxy, StagedMutation};
pub use world::{
    BranchCandidate, BranchSpec, DbCheckpoint, RaceOutcome, RecordedToolStep, ReplayOutcome,
    WorldEngine, WorldError, WorldNode,
};
