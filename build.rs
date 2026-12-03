// Embeds the git revision of the build (AGNI_BUILD_GIT_REV, "+dirty" when
// tracked files differ from HEAD) for the run manifest (src/run.rs).
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let o = Command::new("git").args(args).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn main() {
    let rev = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let dirty = git(&["status", "--porcelain", "-uno"]).map_or(false, |s| !s.is_empty());
    println!("cargo:rustc-env=AGNI_BUILD_GIT_REV={}{}", rev, if dirty { "+dirty" } else { "" });
    for d in [git(&["rev-parse", "--git-dir"]), git(&["rev-parse", "--git-common-dir"])].into_iter().flatten() {
        println!("cargo:rerun-if-changed={}/HEAD", d);
        println!("cargo:rerun-if-changed={}/index", d);
        println!("cargo:rerun-if-changed={}/refs/heads", d);
    }
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
}
