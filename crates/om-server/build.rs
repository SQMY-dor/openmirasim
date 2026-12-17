fn main() {
    println!("cargo:rerun-if-env-changed=OM_BUILD_VERSION");
    let effective = match std::env::var("OM_BUILD_VERSION") {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                env!("CARGO_PKG_VERSION").to_string()
            } else {
                let normalized = trimmed.strip_prefix('v').unwrap_or(trimmed);
                let parsed = semver::Version::parse(normalized).unwrap_or_else(|err| {
                    panic!("invalid OM_BUILD_VERSION `{trimmed}`: {err}");
                });
                parsed.to_string()
            }
        }
        Err(_) => env!("CARGO_PKG_VERSION").to_string(),
    };
    println!("cargo:rustc-env=OM_EFFECTIVE_VERSION={effective}");
}
