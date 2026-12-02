use skill_studio_lib::skills::{
    skill_fork::{fork_skill_with, unfork_skill_with, RealLedgerTool, RealUpstreamFetch},
    skill_update_check::GhCommitLookup,
    write_lease::WriteLease,
};
use std::path::PathBuf;

fn main() -> Result<(), String> {
    let fixture = PathBuf::from(std::env::var_os("FORK_PROOF").expect("disposable fixture"));
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    assert!(home
        .canonicalize()
        .unwrap()
        .starts_with(fixture.canonicalize().unwrap()));
    let name = "alpha";
    let app_data = home.join("app-data");
    let skill = home.join(".agents/skills").join(name);
    let gh_bin = fixture.join("fixture-gh");
    let guard = WriteLease::default().try_acquire(&home)?;
    if std::env::args().nth(1).as_deref() == Some("unfork") {
        return unfork_skill_with(&guard, &home, &app_data, name, &RealLedgerTool);
    }
    let fetch = RealUpstreamFetch {
        gh_bin: gh_bin.clone(),
        cache_dir: app_data.join("cache"),
    };
    let record = fork_skill_with(
        &guard,
        &home,
        &app_data,
        name,
        &skill,
        &RealLedgerTool,
        &fetch,
        &GhCommitLookup { gh_bin },
    )?;
    println!(
        "{} {} {:?} {}",
        record.origin_source, record.path, record.declared_ref, record.base_commit
    );
    Ok(())
}
