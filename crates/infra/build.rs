fn main() {
    // sqlx::migrate! embeds the files; without this a new migration alone does not rebuild the crate.
    println!("cargo:rerun-if-changed=../../migrations");
}
