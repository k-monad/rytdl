use std::env;
use std::error::Error;
use std::fs::File;
use std::path::PathBuf;

use win_resource_builder::resource::{CoffMachine, ResourceFile};
use win_resource_builder::version_info::{Version, VersionInfo};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=Cargo.toml");
    if env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        return Ok(());
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let version = Version::new(
        env!("CARGO_PKG_VERSION_MAJOR").parse()?,
        env!("CARGO_PKG_VERSION_MINOR").parse()?,
        env!("CARGO_PKG_VERSION_PATCH").parse()?,
        0,
    );
    // Both binaries share a product and version but each needs its own file identity.
    for (bin, description) in [
        ("rytdl", "rytdl command-line downloader"),
        ("rytdl-gui", "rytdl desktop downloader"),
    ] {
        let info = VersionInfo::options()
            .file_description(description)
            .internal_name(bin)
            .legal_copyright("Copyright (c) 2026 k-monad and rytdl contributors")
            .create(env!("CARGO_PKG_NAME"), &format!("{bin}.exe"), version)?;
        let mut resources = ResourceFile::new();
        resources.insert_version_info(&info)?;
        let object = out.join(format!("{bin}.obj"));
        resources.write_coff(File::create(&object)?, CoffMachine::cargo_target()?)?;
        println!("cargo::rustc-link-arg-bin={bin}={}", object.display());
    }
    Ok(())
}
