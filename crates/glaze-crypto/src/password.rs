use zeroize::Zeroizing;

use crate::error::CryptoError;

const UPPER: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const UPPER_UNAMBIGUOUS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";

const LOWER: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const LOWER_UNAMBIGUOUS: &[u8] = b"abcdefghijkmnopqrstuvwxyz";

const DIGITS: &[u8] = b"0123456789";
const DIGITS_UNAMBIGUOUS: &[u8] = b"23456789";

const SYMBOLS: &[u8] = b"!@#$%^&*()-_=+[]{};:,.<>?";

/// Minimum supported password length.
pub const MIN_PASSWORD_LEN: usize = 8;
/// Maximum supported password length.
pub const MAX_PASSWORD_LEN: usize = 64;

/// Configuration for `PasswordGenerator`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordPolicy {
    pub length: usize,
    pub include_upper: bool,
    pub include_lower: bool,
    pub include_digits: bool,
    pub include_symbols: bool,
    pub exclude_ambiguous: bool,
}

impl Default for PasswordPolicy {
    fn default() -> Self {
        Self {
            length: 20,
            include_upper: true,
            include_lower: true,
            include_digits: true,
            include_symbols: true,
            exclude_ambiguous: false,
        }
    }
}

/// Unbiased CSPRNG password generator using rejection sampling.
pub struct PasswordGenerator;

impl PasswordGenerator {
    /// Generates a password satisfying `policy` using the OS CSPRNG with unbiased rejection sampling.
    ///
    /// Guarantees at least one character from each enabled character class, then shuffles
    /// the result with an unbiased Fisher-Yates shuffle.
    pub fn generate(policy: &PasswordPolicy) -> Result<Zeroizing<String>, CryptoError> {
        if !(MIN_PASSWORD_LEN..=MAX_PASSWORD_LEN).contains(&policy.length) {
            return Err(CryptoError::InvalidPasswordPolicy(format!(
                "length must be in {MIN_PASSWORD_LEN}..={MAX_PASSWORD_LEN}, got {}",
                policy.length
            )));
        }

        let mut classes: Vec<&[u8]> = Vec::with_capacity(4);
        if policy.include_upper {
            classes.push(if policy.exclude_ambiguous {
                UPPER_UNAMBIGUOUS
            } else {
                UPPER
            });
        }
        if policy.include_lower {
            classes.push(if policy.exclude_ambiguous {
                LOWER_UNAMBIGUOUS
            } else {
                LOWER
            });
        }
        if policy.include_digits {
            classes.push(if policy.exclude_ambiguous {
                DIGITS_UNAMBIGUOUS
            } else {
                DIGITS
            });
        }
        if policy.include_symbols {
            classes.push(SYMBOLS);
        }

        if classes.is_empty() {
            return Err(CryptoError::InvalidPasswordPolicy(
                "at least one character class must be enabled".to_string(),
            ));
        }

        let mut alphabet = Vec::new();
        for class in &classes {
            alphabet.extend_from_slice(class);
        }

        let mut chars = Zeroizing::new(Vec::with_capacity(policy.length));

        // Guarantee at least one character from each enabled class.
        for class in &classes {
            let idx = random_index(class.len())?;
            chars.push(class[idx]);
        }

        // Fill remaining positions uniformly from the combined alphabet.
        while chars.len() < policy.length {
            let idx = random_index(alphabet.len())?;
            chars.push(alphabet[idx]);
        }

        // Unbiased Fisher-Yates shuffle.
        for i in (1..chars.len()).rev() {
            let j = random_index(i + 1)?;
            chars.swap(i, j);
        }

        let password = String::from_utf8(chars.to_vec())
            .map_err(|e| CryptoError::Rng(format!("invalid utf-8 in generated password: {e}")))?;
        Ok(Zeroizing::new(password))
    }
}

/// Returns a uniformly distributed random index in `0..upper` using rejection sampling
/// over OS CSPRNG bytes.
fn random_index(upper: usize) -> Result<usize, CryptoError> {
    debug_assert!(upper > 0 && upper <= 256);
    let upper_u16 = upper as u16;
    let zone = 256 - (256 % upper_u16);
    let mut byte = [0u8; 1];
    loop {
        getrandom::getrandom(&mut byte).map_err(|e| CryptoError::Rng(e.to_string()))?;
        let val = byte[0] as u16;
        if val < zone {
            return Ok((val % upper_u16) as usize);
        }
    }
}
