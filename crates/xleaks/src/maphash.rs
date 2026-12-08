//! `NSSlice`/`NSConcreteMapTable` bucket order.
//!
//! Reconstructed from Foundation `-[NSConcreteMapTable setObject:forKey:]`,
//! `_probeGC` and `-[NSConcreteMapTable grow]` (arm64e).  Keys use the
//! 64-bit mix from `_probeGC`; the table is a power-of-two open-addressed
//! array with linear probing and doubles when `capacity < 2 * count`.
//! Enumeration scans buckets from 0 upward.

#[inline]
pub fn nsslice_hash(x: u64) -> u64 {
    let mut x8 = x.wrapping_add(0xdb03_0049_2813_010a);
    let mut x9 = 0x8d62_71d7_234e_6d5a_u64.wrapping_sub(x);
    x9 ^= x8 << 9;
    let mut x10 = 0x24fc_ffb6_d7ec_fef7_u64.wrapping_sub(x.wrapping_add(x9));
    x10 ^= x9 >> 8;
    let mut x11 = x9.wrapping_add(x10);
    x8 = x8.wrapping_sub(x11);
    x8 ^= x10 >> 38;
    x11 = x10.wrapping_add(x8);
    x9 = x9.wrapping_sub(x11);
    x9 ^= x8 << 23;
    x11 = x8.wrapping_add(x9);
    x10 = x10.wrapping_sub(x11);
    x10 ^= x9 >> 5;
    x11 = x9.wrapping_add(x10);
    x8 = x8.wrapping_sub(x11);
    x8 ^= x10 >> 35;
    x11 = x10.wrapping_add(x8);
    x9 = x9.wrapping_sub(x11);
    x9 ^= x8 << 49;
    x11 = x8.wrapping_add(x9);
    x10 = x10.wrapping_sub(x11);
    x10 ^= x9 >> 11;
    x11 = x9.wrapping_add(x10);
    x8 = x8.wrapping_sub(x11);
    x8 ^= x10 >> 12;
    x11 = x10.wrapping_add(x8);
    x9 = x9.wrapping_sub(x11);
    x9 ^= x8 << 18;
    x8 = x8.wrapping_add(x9);
    x8 = x10.wrapping_sub(x8);
    x8 ^= x9 >> 22;
    x8
}

#[derive(Debug, Clone, Copy)]
enum Entry {
    Empty,
    Used { key: u64, hash_input: u64 },
}

pub struct NSSlice {
    buckets: Vec<Entry>,
    len: usize,
}

impl NSSlice {
    pub fn new() -> Self {
        Self {
            buckets: vec![Entry::Empty; 4],
            len: 0,
        }
    }

    fn find(&self, key: u64, hash_input: u64) -> usize {
        let mask = self.buckets.len() - 1;
        let mut index = (nsslice_hash(hash_input) as usize) & mask;
        loop {
            match self.buckets[index] {
                Entry::Empty => return index,
                Entry::Used { key: existing, .. } if existing == key => return index,
                Entry::Used { .. } => index = (index + 1) & mask,
            }
        }
    }

    pub fn insert(&mut self, key: u64, hash_input: u64) {
        let index = self.find(key, hash_input);
        if matches!(self.buckets[index], Entry::Used { .. }) {
            return;
        }
        self.buckets[index] = Entry::Used { key, hash_input };
        self.len += 1;
        if self.buckets.len() < self.len * 2 {
            self.grow();
        }
    }

    fn grow(&mut self) {
        let new_len = self.buckets.len() * 2;
        let old = std::mem::replace(&mut self.buckets, vec![Entry::Empty; new_len]);
        self.len = 0;
        for entry in old {
            if let Entry::Used { key, hash_input } = entry {
                let index = self.find(key, hash_input);
                self.buckets[index] = Entry::Used { key, hash_input };
                self.len += 1;
            }
        }
    }

    pub fn order(&self) -> Vec<u64> {
        self.buckets
            .iter()
            .filter_map(|entry| match *entry {
                Entry::Used { key, .. } => Some(key),
                Entry::Empty => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_bucket_order_matches_foundation() {
        // `NSMapTable mapTableWithKeyOptions:0x502 valueOptions:0` with keys
        // 3,10,...,136; expected enumeration from NSConcreteMapTable.
        let mut slice = NSSlice::new();
        for i in 0..20u64 {
            let key = i * 7 + 3;
            slice.insert(key, key);
        }
        let expected = [
            101, 136, 80, 45, 59, 3, 122, 115, 24, 87, 10, 52, 38, 31, 94, 17, 129, 73, 66, 108,
        ];
        assert_eq!(slice.order(), expected);
    }

    #[test]
    fn live_map_uses_shifted_address_hash_input() {
        // liveMap key options 0x102 use `_probeGC`'s opaque personality:
        // hash input is `address >> 3`.  The bucket order is therefore the
        // same as hashing the unshifted keys directly.
        let mut slice = NSSlice::new();
        for i in 0..20u64 {
            let key = (i * 7 + 3) << 3;
            slice.insert(key, key >> 3);
        }
        let expected = [
            101, 136, 80, 45, 59, 3, 122, 115, 24, 87, 10, 52, 38, 31, 94, 17, 129, 73, 66, 108,
        ];
        let order: Vec<u64> = slice.order().iter().map(|key| key >> 3).collect();
        assert_eq!(order, expected);
    }
}
