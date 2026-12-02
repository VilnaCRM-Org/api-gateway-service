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

/// The `ENV` instruction of the `prod` stage of the `Dockerfile`, one trimmed entry per line, without the
/// trailing continuation.
fn prod_environment() -> Vec<&'static str> {
    include_str!("../../../../Dockerfile")
        .lines()
        .map(str::trim)
        .skip_while(|line| !line.starts_with("FROM gcr.io/distroless/"))
        .skip_while(|line| !line.starts_with("ENV "))
        .map(|line| {
            line.trim_start_matches("ENV ")
                .trim_end_matches('\\')
                .trim()
        })
        .take_while(|line| !line.starts_with("USER "))
        .collect()
}

#[test]
fn the_production_image_commits_mimalloc_arenas_on_first_touch_and_purges_freed_pages_at_once() {
    let environment = prod_environment();

    assert!(
        environment.contains(&"MIMALLOC_ARENA_EAGER_COMMIT=0"),
        "{environment:?}"
    );
    assert!(
        environment.contains(&"MIMALLOC_PURGE_DELAY=0"),
        "{environment:?}"
    );
}
