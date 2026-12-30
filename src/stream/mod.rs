//! Stream resolution: video ID -> playable audio URL, with automatic failover.
//!
//! - `format`   : itag preference / quality tiers / best-format selection
//! - `resolver` : the `StreamResolver` trait and result/error types
//! - `innertube`: native resolver (innertube-rs: InnerTube player + QuickJS decipher)
//! - `ytdlp`    : fallback resolver (self-managed yt-dlp.exe; URL resolution only)
//! - `verify`   : cheap check that a URL really streams (reads past the 1 MiB PO-token cut-off)
//! - `health`   : per resolver/client success tracking, cooldowns, retests
//! - `chain`    : walks resolvers in order, applies the quality guard, records health

pub mod chain;
pub mod format;
pub mod health;
pub mod innertube;
pub mod resolver;
pub mod verify;
pub mod ytdlp;

pub use chain::{Attempt, AttemptOutcome, ChainError, ResolverChain};
pub use format::{AudioFormat, Codec, Tier};
pub use resolver::{ResolveError, ResolvedStream, StreamResolver};
