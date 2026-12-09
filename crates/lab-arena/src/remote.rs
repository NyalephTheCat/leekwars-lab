//! Playing a match's pairs elsewhere: the hook distributed execution (`lab-jobs`) plugs into
//! an [`Arena`](crate::Arena) with [`Arena::set_remote`](crate::Arena::set_remote).
//!
//! The arena keeps everything that decides a match (pairs fed to the test in index order, the
//! cut at the deciding pair, the fights stored): a remote only replaces the local batch that
//! plays pairs, so results do not depend on where pairs were played (B-008, B-020).

use lab_ledger::{FightRow, Ledger};
use leekwars_batch::Cancel;

use crate::Error;
use crate::runner::{LoadedAi, Mode};
use crate::suite::Suite;

/// Pairs a match asks for.
#[derive(Debug)]
pub struct PairsRequest<'r> {
    /// The match (its row exists, status `running`).
    pub match_id: i64,
    /// AI A (side 1 in the first fight of each pair).
    pub a: &'r LoadedAi,
    /// AI B.
    pub b: &'r LoadedAi,
    /// The suite's ledger row.
    pub suite_id: i32,
    /// The suite.
    pub suite: &'r Suite,
    /// First pair asked for.
    pub start: u32,
    /// Pairs asked for (`start .. start + count`).
    pub count: u32,
    /// The match never asks for pairs at or past this index (its first pair plus its maximum
    /// number of pairs): a remote may queue pairs ahead of the request up to it.
    pub end: u32,
    /// How the AIs run.
    pub mode: &'r Mode,
    /// Data version row the fights must be played with.
    pub data_version_id: i32,
    /// Engine version row the fights must be played with.
    pub engine_version_id: i32,
    /// The arena's cancellation token.
    pub cancel: &'r Cancel,
}

/// Plays pairs of a match somewhere else than the arena's own threads.
pub trait RemotePairs {
    /// Plays pairs `start .. start + count` of the request, both fights of each (A on side 1,
    /// then on side 2). Same contract as the local batch: one entry per pair in index order,
    /// `None` for pairs not completed because of a cancellation (only a suffix), an error when
    /// a fight could not be played. Rows are those the local batch would give (the arena
    /// stores them).
    fn play_pairs(
        &mut self,
        ledger: &mut Ledger,
        request: &PairsRequest<'_>,
    ) -> Result<Vec<Option<[FightRow; 2]>>, Error>;

    /// The match is over (decided, cancelled, failed or at its limit): drops the work queued
    /// for it ahead of the requests.
    fn finish_match(&mut self, ledger: &mut Ledger, match_id: i64) -> Result<(), Error>;
}
