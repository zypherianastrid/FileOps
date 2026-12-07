//! Build script for `fileops-service` embedding the UAC `requireAdministrator` manifest.

fn main() {
    println!("cargo:rustc-link-arg-bin=fileops-service=/MANIFESTUAC:level='requireAdministrator' uiAccess='false'");
}
