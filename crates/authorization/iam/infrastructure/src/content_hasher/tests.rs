use iam_domain::{ContentHasher as _, DocumentHash};

use super::Sha256ContentHasher;

fn hex(content: &[u8]) -> String {
    DocumentHash::from(Sha256ContentHasher.hash(content)).to_string()
}

#[test]
fn the_hash_is_the_sha256_of_the_bytes() {
    assert_eq!(
        hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn equal_bytes_have_equal_hashes_and_different_bytes_different_ones() {
    let hasher = Sha256ContentHasher;

    assert_eq!(hasher.hash(b"{ me { id } }"), hasher.hash(b"{ me { id } }"));
    assert_ne!(hasher.hash(b"{ me { id } }"), hasher.hash(b"{ me { ID } }"));
}
