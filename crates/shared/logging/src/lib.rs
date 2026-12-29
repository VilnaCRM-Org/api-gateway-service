//! Shared kernel, logging layer: how every service of `VilnaCRM` writes its log.
//!
//! - One JSON object per line ([`format::JsonLines`]), with the fields of [`fields::COMMON`] and the
//!   ones that the service lists; the value of any other field is not written.
//! - Every text passes the scrubber ([`scrub::clean`]), the last net below the rules of the code.
//! - A call that failed is one entry of [`log_failure!`], written where the cause is known. It names
//!   the operation, the dependency and a fixed word for the kind of the error.
//! - A value that must never be printed is a [`Sensitive`].
//!
//! The files of this crate are the same in every Rust service. Change them in the service template
//! first. What differs between services is given to [`format::JsonLines`] and
//! [`failure::install_classifier`].

pub mod failure;
pub mod fields;
pub mod format;
pub mod panic;
pub mod scrub;
pub mod sensitive;

pub use failure::{Classified, Dependency, DependencyFailure, ErrorKind};
pub use format::{Identity, JsonLines};
pub use sensitive::Sensitive;
/// For the expansion of [`log_failure!`].
#[doc(hidden)]
pub use tracing;
