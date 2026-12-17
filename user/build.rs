// SPDX-License-Identifier: GPL-3.0-or-later
// Link every user program with user/user.ld (addresses and segment permissions).
fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{dir}/user.ld");
    println!("cargo:rerun-if-changed=user.ld");
}
