use anyhow::{Result, bail, ensure};
use std::fmt;

pub const REPORT_LEN: usize = 64;
pub const ZONE_COUNT: u8 = 9;

const KEY: [u32; 4] = [0xcaa5baca, 0xbc2a8a6d, 0xca5a9eba, 0x9bb88bca];
const DELTA: u32 = 0x9e37_79b9;

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Report([u8; REPORT_LEN]);

impl Report {
    pub fn new(plaintext: [u8; REPORT_LEN]) -> Self {
        Self(plaintext)
    }

    pub fn query(command: u8) -> Self {
        let mut bytes = [0; REPORT_LEN];
        bytes[0] = 1;
        bytes[1] = 6;
        bytes[2] = command;
        bytes[3] = 1;
        Self(bytes)
    }

    pub fn version() -> Self {
        let mut report = Self::query(0x04);
        report.0[1] = 4;
        report
    }

    pub fn profile() -> Self {
        Self::query(0x51)
    }

    pub fn led_effect() -> Self {
        Self::query(0x11)
    }

    pub fn set_led_effect(effect: u8) -> Self {
        let mut report = Self::query(0x11);
        report.0[3] = 4;
        report.0[5] = effect;
        report
    }

    pub fn key(zone: u8) -> Result<Self> {
        ensure!(zone < ZONE_COUNT, "zone {zone} is out of range");
        let mut report = Self::query(0x10);
        report.0[5] = zone;
        Ok(report)
    }

    pub fn set_key(zone: u8, function: u32) -> Result<Self> {
        ensure!(zone < ZONE_COUNT, "zone {zone} is out of range");
        let mut bytes = [0; REPORT_LEN];
        bytes[0] = 1;
        bytes[1] = 6;
        bytes[2] = 0x10;
        bytes[3] = 4;
        bytes[5] = zone;
        bytes[6..10].copy_from_slice(&function.to_le_bytes());
        Ok(Self(bytes))
    }

    pub fn command(&self) -> u8 {
        self.0[2]
    }

    pub fn access(&self) -> u8 {
        self.0[3]
    }

    pub fn zone(&self) -> u8 {
        self.0[5]
    }

    pub fn key_function(&self) -> u32 {
        u32::from_le_bytes(self.0[6..10].try_into().expect("fixed-size slice"))
    }

    pub fn profile_index(&self) -> u8 {
        self.0[4]
    }

    pub fn led_effect_value(&self) -> u8 {
        self.0[5]
    }

    pub fn version_string(&self) -> String {
        format!("{}.{}.{}", self.0[10], self.0[11], self.0[12])
    }

    pub fn as_bytes(&self) -> &[u8; REPORT_LEN] {
        &self.0
    }

    pub fn encode(&self) -> [u8; REPORT_LEN] {
        let mut output = self.0;
        for block in output.as_chunks_mut::<8>().0 {
            encrypt_block(block);
        }
        output
    }

    pub fn decode(input: &[u8]) -> Result<Self> {
        ensure!(
            input.len() == REPORT_LEN,
            "expected 64 bytes, got {}",
            input.len()
        );
        let mut output = [0; REPORT_LEN];
        output.copy_from_slice(input);
        for block in output.as_chunks_mut::<8>().0 {
            decrypt_block(block);
        }
        let report = Self(output);
        if report.0[0] & 0x1f != 1 || !matches!(report.0[1] & 0x3f, 1 | 4 | 6 | 7 | 0x0b) {
            bail!("not a UC1104 configuration report: {:02x?}", &output[..8]);
        }
        Ok(report)
    }
}

impl fmt::Display for Report {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, byte) in self.0.iter().enumerate() {
            if index != 0 {
                formatter.write_str(" ")?;
            }
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Report {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

fn encrypt_block(block: &mut [u8]) {
    let mut left = u32::from_le_bytes(block[..4].try_into().expect("eight-byte block"));
    let mut right = u32::from_le_bytes(block[4..].try_into().expect("eight-byte block"));
    let mut sum = DELTA;
    for _ in 0..32 {
        left = left.wrapping_add(
            ((KEY[0].wrapping_add(right.wrapping_shl(4))) ^ (KEY[1].wrapping_add(right >> 5)))
                ^ right.wrapping_add(sum),
        );
        right = right.wrapping_add(
            ((KEY[2].wrapping_add(left.wrapping_shl(4))) ^ left.wrapping_add(sum))
                ^ (KEY[3].wrapping_add(left >> 5)),
        );
        sum = sum.wrapping_add(DELTA);
    }
    block[..4].copy_from_slice(&left.to_le_bytes());
    block[4..].copy_from_slice(&right.to_le_bytes());
}

fn decrypt_block(block: &mut [u8]) {
    let mut left = u32::from_le_bytes(block[..4].try_into().expect("eight-byte block"));
    let mut right = u32::from_le_bytes(block[4..].try_into().expect("eight-byte block"));
    let mut sum = DELTA.wrapping_mul(32);
    for _ in 0..32 {
        right = right.wrapping_sub(
            ((KEY[2].wrapping_add(left.wrapping_shl(4))) ^ left.wrapping_add(sum))
                ^ (KEY[3].wrapping_add(left >> 5)),
        );
        left = left.wrapping_sub(
            ((KEY[0].wrapping_add(right.wrapping_shl(4))) ^ (KEY[1].wrapping_add(right >> 5)))
                ^ right.wrapping_add(sum),
        );
        sum = sum.wrapping_sub(DELTA);
    }
    block[..4].copy_from_slice(&left.to_le_bytes());
    block[4..].copy_from_slice(&right.to_le_bytes());
}
