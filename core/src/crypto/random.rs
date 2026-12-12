//! Operating-system randomness.

pub fn fill(buf: &mut [u8]) -> Result<(), String> {
    getrandom::fill(buf).map_err(|e| format!("random number generator failure: {e}"))
}

pub fn random_bytes(len: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; len];
    fill(&mut buf)?;
    Ok(buf)
}

pub fn random_array<const N: usize>() -> Result<[u8; N], String> {
    let mut buf = [0u8; N];
    fill(&mut buf)?;
    Ok(buf)
}

/// The operating system's generator behind the `rand_core` 0.6 traits that the Sui SDK takes.
pub struct OsRandom;

impl rand_core::RngCore for OsRandom {
    fn next_u32(&mut self) -> u32 {
        let mut buf = [0u8; 4];
        self.fill_bytes(&mut buf);
        u32::from_le_bytes(buf)
    }

    fn next_u64(&mut self) -> u64 {
        let mut buf = [0u8; 8];
        self.fill_bytes(&mut buf);
        u64::from_le_bytes(buf)
    }

    /// Panics if the system has no randomness; signing uses `try_fill_bytes`, which does not.
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        fill(dest).expect("operating system randomness is unavailable");
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        getrandom::fill(dest).map_err(|_| {
            let code = core::num::NonZeroU32::MIN.saturating_add(rand_core::Error::CUSTOM_START);
            rand_core::Error::from(code)
        })
    }
}

impl rand_core::CryptoRng for OsRandom {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_requested_length() {
        assert_eq!(random_bytes(0).unwrap().len(), 0);
        assert_eq!(random_bytes(33).unwrap().len(), 33);
    }

    #[test]
    fn successive_outputs_differ() {
        assert_ne!(random_array::<32>().unwrap(), random_array::<32>().unwrap());
    }

    #[test]
    fn output_is_not_all_zero() {
        assert!(random_array::<32>().unwrap().iter().any(|b| *b != 0));
    }

    #[test]
    fn the_rand_core_adapter_fills_everything_it_is_given() {
        use rand_core::RngCore;
        let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
        OsRandom.try_fill_bytes(&mut a).unwrap();
        OsRandom.fill_bytes(&mut b);
        assert!(a.iter().any(|x| *x != 0) && b.iter().any(|x| *x != 0));
        assert_ne!(a, b);
        assert_ne!(OsRandom.next_u64(), OsRandom.next_u64());
        assert!((0..4).any(|_| OsRandom.next_u32() != 0));
    }
}
