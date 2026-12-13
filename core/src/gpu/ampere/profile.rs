//! Native control-device ABI. The SM version identifies the guest target, not shader coverage.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Profile {
    Sm87,
    Sm88,
}

impl Profile {
    pub(crate) fn from_flags(flags: u64) -> Option<Self> {
        match flags {
            0x8000_0000_0000_0005 => Some(Self::Sm87),
            0x8000_0000_0000_0006 | 0x8000_0000_0000_0007 => Some(Self::Sm88),
            _ => None,
        }
    }

    pub(crate) fn characteristics(self) -> [u8; 0xd0] {
        let sm = match self {
            Self::Sm87 => 0x807,
            Self::Sm88 => 0x808,
        };
        let mut bytes = [0; 0xd0];
        let mut word = |offset: usize, value: u32| {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes())
        };
        word(0, 0x170);
        word(4, 0xe);
        word(0xc, 1); // One virtual GPC with two TPCs.
        word(0x20, 2);
        word(0x24, 0x20);
        word(0x28, 4096);
        word(0x30, 27);
        word(0x34, 4096);
        word(0x38, 1);
        word(0x3c, sm);
        word(0x40, sm);
        word(0x44, 128);
        word(0x48, 40);
        // Guest class IDs describe the target. Submission still rejects unsupported engines.
        word(0x58, 0x902d);
        word(0x5c, 0xc797);
        word(0x60, 0xc7c0);
        word(0x64, 0xc76f);
        word(0x68, 0xa140);
        word(0x6c, super::copy::CLASS);
        word(0xb4, 1);
        bytes[0x74..0x76].copy_from_slice(&(-1i16).to_le_bytes());
        bytes
    }
}

#[test]
fn native_profile_depends_on_flags_not_title() {
    for (flag, version) in [(5, 0x807), (6, 0x808), (7, 0x808)] {
        let bytes = Profile::from_flags(0x8000_0000_0000_0000 | flag)
            .unwrap()
            .characteristics();
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!(word(0x3c), version);
        assert_eq!(word(0x40), version);
        assert_eq!(word(0x6c), super::copy::CLASS);
    }
    assert!(Profile::from_flags(5).is_none());
}
