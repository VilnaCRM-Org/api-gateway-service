//! Binary entry point of the service: one call into the library.

use std::process::ExitCode;

use mimalloc::MiMalloc;

/// mimalloc serves every allocation of the process: its thread-local heaps avoid the arena
/// contention of the system allocator under many tokio workers (Story 2.2 of #23, FR-12).
///
/// Its options come from the environment of the process. The `prod` stage of the `Dockerfile` sets
/// `MIMALLOC_ARENA_EAGER_COMMIT=0` and `MIMALLOC_PURGE_DELAY=0`: with the defaults the resident memory of
/// the gateway and of `iam-control` was about twice that of the system allocator.
#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

fn main() -> ExitCode {
    service::run()
}

#[cfg(test)]
#[path = "main/tests.rs"]
mod tests;
