//! Small hashing and randomness helpers shared by the modules.

use blake2::{Blake2s256, Digest};

/// BLAKE2s-256 over the concatenation of `parts`.
pub(crate) fn blake2s(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Blake2s256::new();
    for p in parts {
        h.update(p);
    }
    let out = h.finalize();
    let mut a = [0u8; 32];
    a.copy_from_slice(&out);
    a
}

/// Fills an array from the operating system's RNG.
#[cfg(feature = "rand")]
pub(crate) fn random<const N: usize>() -> crate::Result<[u8; N]> {
    let mut a = [0u8; N];
    getrandom::fill(&mut a).map_err(|e| crate::Error::Random(e.to_string()))?;
    Ok(a)
}

#[cfg(test)]
mod tests {
    #[test]
    fn blake2s_concatenates() {
        assert_eq!(super::blake2s(&[b"ab", b"c"]), super::blake2s(&[b"abc"]));
        // RFC 7693 appendix B style check: BLAKE2s-256("abc").
        assert_eq!(
            hex::encode(super::blake2s(&[b"abc"])),
            "508c5e8c327c14e2e1a72ba34eeb452f37458b209ed63a294d999b4c86675982"
        );
    }
}
