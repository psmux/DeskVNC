#[path = "../../scripts/build_stamp.rs"]
mod build_stamp;

fn main() {
    build_stamp::stamp_git_provenance();
}
