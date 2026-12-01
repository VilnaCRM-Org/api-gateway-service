/// The `[profile.release]` table of the workspace manifest, one trimmed line per entry.
fn release_profile() -> Vec<&'static str> {
    include_str!("../../../../Cargo.toml")
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[profile.release]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect()
}

#[test]
fn the_release_build_links_with_fat_lto_in_one_codegen_unit_and_keeps_unwinding() {
    let profile = release_profile();

    assert!(profile.contains(&"lto = \"fat\""), "{profile:?}");
    assert!(profile.contains(&"codegen-units = 1"), "{profile:?}");
    assert!(profile.contains(&"panic = \"unwind\""), "{profile:?}");
    assert!(profile.contains(&"strip = \"symbols\""), "{profile:?}");
}

#[test]
fn the_global_allocator_is_mimalloc() {
    assert_eq!(
        std::any::type_name_of_val(&super::GLOBAL),
        "mimalloc::MiMalloc"
    );
}
