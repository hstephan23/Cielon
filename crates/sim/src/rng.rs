use cielon_sync::Entropy;
use std::sync::Mutex;

/// xoshiro256** with a SplitMix64 seed expansion. Never use for secrets.
pub struct SimEntropy(Mutex<[u64; 4]>);

impl SimEntropy {
    pub fn new(mut seed: u64) -> Self {
        let state = std::array::from_fn(|_| {
            seed = seed.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            z ^ (z >> 31)
        });
        Self(Mutex::new(state))
    }
}

impl Entropy for SimEntropy {
    // Entropy's uuid_v4 and peer_id both draw from this stream.
    fn u64(&self) -> u64 {
        let mut s = self.0.lock().unwrap();
        let result = s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        result
    }
}

#[test]
fn splitmix_xoshiro_reference_stream() {
    let rng = SimEntropy::new(1);
    assert_eq!(rng.u64(), 12966619160104079557);
    assert_eq!(rng.u64(), 9600361134598540522);
    let copy = SimEntropy::new(1);
    copy.u64();
    copy.u64();
    assert_eq!(rng.peer_id(), copy.peer_id());
    assert_eq!(rng.uuid_v4(), copy.uuid_v4());
}
