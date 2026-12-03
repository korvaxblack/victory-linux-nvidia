//! `victory re`: the reverse-engineering harness's command line (`study/re-build-spec.md` §2.8, component A):
//! records read, classified and reported on the owner's machine. (Reserved by the seam; A fills it.)

use anyhow::Result;
use clap::Args;

/// The harness's subcommands (filled by component A).
#[derive(Args)]
pub(crate) struct Options {}

pub(crate) fn run(options: Options) -> Result<()> {
    let Options {} = options;
    anyhow::bail!("victory re: not built yet (the harness's command line is component A's)")
}
