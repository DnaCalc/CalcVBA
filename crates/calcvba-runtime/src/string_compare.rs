//! VBA string ordering shared by execution backends and StrComp.
use std::cmp::Ordering;

pub fn compare_utf16(left: &[u16], right: &[u16], text: bool) -> Ordering {
    if !text {
        return left.cmp(right);
    }
    #[cfg(all(target_os = "windows", not(miri)))]
    if let (Ok(left_len), Ok(right_len)) = (i32::try_from(left.len()), i32::try_from(right.len())) {
        // SAFETY: both buffers remain live for their explicit UTF-16 lengths.
        let result = unsafe {
            windows_sys::Win32::Globalization::CompareStringW(
                windows_sys::Win32::Globalization::LOCALE_USER_DEFAULT,
                // Excel VBA's text compare ignores width and kana type too (text-edges.1880 to
                // .1897 in vra1's atlas run: "\u{FF21}" = "A", katakana = hiragana).
                windows_sys::Win32::Globalization::NORM_IGNORECASE
                    | windows_sys::Win32::Globalization::NORM_IGNOREKANATYPE
                    | windows_sys::Win32::Globalization::NORM_IGNOREWIDTH,
                left.as_ptr(),
                left_len,
                right.as_ptr(),
                right_len,
            )
        };
        match result {
            1 => return Ordering::Less,
            2 => return Ordering::Equal,
            3 => return Ordering::Greater,
            _ => {}
        }
    }
    word_sort_key(left).cmp(&word_sort_key(right))
}

#[derive(Default, PartialEq, Eq, PartialOrd, Ord)]
struct WordSortKey {
    primary: Vec<u32>,
    accents: Vec<u8>,
    widths: Vec<u8>,
    punctuation: Vec<(usize, u8)>,
}

/// shlwapi's `StrCmpLogicalW` off Windows: the text ordering with each run of digits compared
/// as a number, whatever its length.
///
/// Excel 16.0.20625 on Windows 11 (vbe2, cmp1.bas, 34 pairs): "a2" before "a10"; of equal
/// numbers the one with more leading zeros first ("x001", "x01", "x1"; "00" before "0"); case
/// ignored; a hyphen or an apostrophe decides only between otherwise equal strings ("ab" before
/// "a-b", "1" before "-1"); a sharp s equals "ss"; a fullwidth digit counts as its digit.
pub fn compare_logical_utf16(left: &[u16], right: &[u16]) -> Ordering {
    sort_key(left, true).cmp(&sort_key(right, true))
}

fn word_sort_key(units: &[u16]) -> WordSortKey {
    sort_key(units, false)
}

/// The primary weight a number starts with: among the digits' own (script 13), so that numbers
/// follow punctuation and precede letters as digits do.
const NUMBER_WEIGHT: u32 = 0x0d00;

// Use the default Latin weights on the portable path. Other characters
// retain their folded code point order after the shared Latin range (a
// character beyond the BMP after U+FFFF, as Excel VBA's text compare).
//
// With `numbers`, a run of digits is one number: its weight, the count of its digits after the
// leading zeros, then those digits. Equal numbers are compared by decreasing count of leading
// zeros before moving on to the next text (Decl5Safe: "a01b" sorts before "a1a").
fn sort_key(units: &[u16], numbers: bool) -> WordSortKey {
    let mut key = WordSortKey::default();
    let points = fold(units, numbers);
    let mut at = 0;
    while at < points.len() {
        let point = points[at];
        at += 1;
        let digit = |point: u32| (0x30..=0x39).contains(&point);
        if numbers && digit(point) {
            let start = at - 1;
            while at < points.len() && digit(points[at]) {
                at += 1;
            }
            let run = &points[start..at];
            let leading = run.iter().take_while(|&&digit| digit == 0x30).count();
            key.primary.push(NUMBER_WEIGHT);
            key.primary.push((run.len() - leading) as u32);
            key.primary.extend(&run[leading..]);
            key.primary.push(u32::MAX - leading as u32);
            key.accents.push(2);
            key.widths.push(2);
            continue;
        }
        let weight = match point {
            0..=0xff => LATIN1_WEIGHTS[point as usize],
            0x0300..=0x036f => COMBINING_WEIGHTS[(point - 0x0300) as usize],
            _ => {
                key.primary.push(0x10000 + point);
                key.accents.push(2);
                key.widths.push(2);
                continue;
            }
        };
        let [script, primary, accent, case] = weight.to_be_bytes();
        match script {
            0 => {}
            1 => {
                if let Some(previous) = key.accents.last_mut() {
                    *previous = previous.saturating_add(accent);
                } else {
                    key.accents.push(accent);
                }
            }
            6 => key.punctuation.push((key.primary.len(), primary)),
            _ => {
                key.primary
                    .push(u32::from(u16::from_be_bytes([script, primary])));
                key.accents.push(accent);
                key.widths.push(case & !0x10);
            }
        }
    }
    key
}

// The default Latin-1 and Combining Diacritical Marks weights are from the
// Windows 11 Sorting Weight Table, published by Microsoft.
// https://www.microsoft.com/en-us/download/details.aspx?id=10921
// Text comparison uses separate primary, diacritic and punctuation keys
// as described in MS-UCODEREF 3.1.5.2.4.

#[rustfmt::skip]
const LATIN1_WEIGHTS: [u32; 256] = [
    0x0000_0000, 0x0603_0202, 0x0604_0202, 0x0605_0202, 0x0606_0202, 0x0607_0202, 0x0608_0202, 0x0609_0202,
    0x060a_0202, 0x0705_0202, 0x0706_0202, 0x0707_0202, 0x0708_0202, 0x0709_0202, 0x060b_0202, 0x060c_0202,
    0x060d_0202, 0x060e_0202, 0x060f_0202, 0x0610_0202, 0x0611_0202, 0x0612_0202, 0x0613_0202, 0x0614_0202,
    0x0615_0202, 0x0616_0202, 0x0617_0202, 0x0618_0202, 0x0619_0202, 0x061a_0202, 0x061b_0202, 0x061c_0202,
    0x0702_0202, 0x071c_0202, 0x071d_0202, 0x071f_0202, 0x0721_0202, 0x0723_0202, 0x0725_0202, 0x0680_0202,
    0x0727_0202, 0x072a_0202, 0x072d_0202, 0x0803_0202, 0x072f_0202, 0x0682_0202, 0x0733_0202, 0x0735_0202,
    0x0d03_0202, 0x0d1a_0202, 0x0d1c_0202, 0x0d1e_0202, 0x0d20_0202, 0x0d22_0202, 0x0d24_0202, 0x0d26_0202,
    0x0d28_0202, 0x0d2a_0202, 0x0737_0202, 0x073a_0202, 0x080e_0202, 0x0812_0202, 0x0814_0202, 0x073c_0202,
    0x073e_0202, 0x0e02_0212, 0x0e09_0212, 0x0e0a_0212, 0x0e1a_0212, 0x0e21_0212, 0x0e23_0212, 0x0e25_0212,
    0x0e2c_0212, 0x0e32_0212, 0x0e35_0212, 0x0e36_0212, 0x0e48_0212, 0x0e51_0212, 0x0e70_0212, 0x0e7c_0212,
    0x0e7e_0212, 0x0e89_0212, 0x0e8a_0212, 0x0e91_0212, 0x0e99_0212, 0x0e9f_0212, 0x0ea2_0212, 0x0ea4_0212,
    0x0ea6_0212, 0x0ea7_0212, 0x0ea9_0212, 0x073f_0202, 0x0741_0202, 0x0742_0202, 0x0743_0202, 0x0744_0202,
    0x0748_0202, 0x0e02_0202, 0x0e09_0202, 0x0e0a_0202, 0x0e1a_0202, 0x0e21_0202, 0x0e23_0202, 0x0e25_0202,
    0x0e2c_0202, 0x0e32_0202, 0x0e35_0202, 0x0e36_0202, 0x0e48_0202, 0x0e51_0202, 0x0e70_0202, 0x0e7c_0202,
    0x0e7e_0202, 0x0e89_0202, 0x0e8a_0202, 0x0e91_0202, 0x0e99_0202, 0x0e9f_0202, 0x0ea2_0202, 0x0ea4_0202,
    0x0ea6_0202, 0x0ea7_0202, 0x0ea9_0202, 0x074a_0202, 0x074c_0202, 0x074e_0202, 0x0750_0202, 0x061d_0202,
    0x0cfa_1d02, 0x0cfa_1e02, 0x0cfa_1f02, 0x0cfa_2002, 0x0cfa_2102, 0x0cfa_2202, 0x0cfa_2302, 0x0cfa_2402,
    0x0cfa_2502, 0x0cfa_2602, 0x0cfa_2702, 0x0cfa_2802, 0x0cfa_2902, 0x0cfa_2a02, 0x0cfa_2b02, 0x0cfa_2c02,
    0x0cfa_2d02, 0x0cfa_2e02, 0x0cfa_2f02, 0x0cfa_3002, 0x0cfa_3102, 0x0cfa_3202, 0x0cfa_3302, 0x0cfa_3402,
    0x0cfa_3502, 0x0cfa_3602, 0x0cfa_3702, 0x0cfa_3802, 0x0cfa_3902, 0x0cfa_3a02, 0x0cfa_3b02, 0x0cfa_3c02,
    0x0704_0202, 0x0751_0202, 0x0797_0202, 0x0798_0202, 0x0799_0202, 0x079a_0202, 0x0752_0202, 0x0a06_0202,
    0x0753_0202, 0x0a07_0202, 0x0e02_030e, 0x0818_0202, 0x0a08_0202, 0x0000_0000, 0x0a09_0202, 0x0754_0202,
    0x0a0a_0202, 0x0817_0202, 0x0d1c_020e, 0x0d1e_020e, 0x0755_0202, 0x0a0b_0202, 0x0a0c_0202, 0x0a0d_0202,
    0x0756_0202, 0x0d1a_020e, 0x0e7c_030e, 0x081a_0202, 0x0d0d_0202, 0x0d11_0202, 0x0d15_0202, 0x0757_0202,
    0x0e02_0f12, 0x0e02_0e12, 0x0e02_1212, 0x0e02_1912, 0x0e02_1312, 0x0e02_1a12, 0x0000_0000, 0x0e0a_1c12,
    0x0e21_0f12, 0x0e21_0e12, 0x0e21_1212, 0x0e21_1312, 0x0e32_0f12, 0x0e32_0e12, 0x0e32_1212, 0x0e32_1312,
    0x0e1a_6812, 0x0e70_1912, 0x0e7c_0f12, 0x0e7c_0e12, 0x0e7c_1212, 0x0e7c_1912, 0x0e7c_1312, 0x081c_0202,
    0x0e7c_2112, 0x0e9f_0f12, 0x0e9f_0e12, 0x0e9f_1212, 0x0e9f_1312, 0x0ea7_0e12, 0x0000_0000, 0x0000_0000,
    0x0e02_0f02, 0x0e02_0e02, 0x0e02_1202, 0x0e02_1902, 0x0e02_1302, 0x0e02_1a02, 0x0000_0000, 0x0e0a_1c02,
    0x0e21_0f02, 0x0e21_0e02, 0x0e21_1202, 0x0e21_1302, 0x0e32_0f02, 0x0e32_0e02, 0x0e32_1202, 0x0e32_1302,
    0x0e1a_6802, 0x0e70_1902, 0x0e7c_0f02, 0x0e7c_0e02, 0x0e7c_1202, 0x0e7c_1902, 0x0e7c_1302, 0x081d_0202,
    0x0e7c_2102, 0x0e9f_0f02, 0x0e9f_0e02, 0x0e9f_1202, 0x0e9f_1302, 0x0ea7_0e02, 0x0000_0000, 0x0ea7_1302,
];

#[rustfmt::skip]
const COMBINING_WEIGHTS: [u32; 112] = [
    0x0100_0d00, 0x0100_0c00, 0x0100_1000, 0x0100_1700, 0x0100_1500, 0x0100_3e00, 0x0100_1300, 0x0100_0e00,
    0x0100_1100, 0x0100_3f00, 0x0100_1800, 0x0100_1b00, 0x0100_1200, 0x0100_0300, 0x0100_4100, 0x0100_4200,
    0x0100_4300, 0x0100_4400, 0x0100_4500, 0x0100_4600, 0x0100_4700, 0x0100_4800, 0x0100_4900, 0x0100_4a00,
    0x0100_4b00, 0x0100_4c00, 0x0100_4d00, 0x0100_4e00, 0x0100_4f00, 0x0100_5000, 0x0100_5100, 0x0100_5200,
    0x0100_5300, 0x0100_5400, 0x0100_5500, 0x0100_5600, 0x0100_5700, 0x0100_5800, 0x0100_5900, 0x0100_1a00,
    0x0100_1900, 0x0100_5a00, 0x0100_5b00, 0x0100_5c00, 0x0100_5d00, 0x0100_5e00, 0x0100_5f00, 0x0100_6000,
    0x0100_6100, 0x0100_6200, 0x0100_6300, 0x0100_6400, 0x0100_6500, 0x0100_1c00, 0x0100_1c00, 0x0100_1d00,
    0x0100_1e00, 0x0100_6700, 0x0100_6800, 0x0100_6900, 0x0100_6a00, 0x0100_6b00, 0x0100_6c00, 0x0100_6d00,
    0x0100_0d00, 0x0100_0c00, 0x0100_8d00, 0x0100_4600, 0x0100_1d00, 0x0100_9000, 0x0100_7400, 0x0100_7500,
    0x0100_7600, 0x0100_5c00, 0x0100_5d00, 0x0100_5e00, 0x0100_5f00, 0x0100_6000, 0x0100_6100, 0x0000_0000,
    0x0100_5400, 0x0100_5500, 0x0100_5600, 0x0100_5700, 0x0100_5800, 0x0100_5900, 0x0100_5a00, 0x0100_5b00,
    0x0100_1e00, 0x0100_1f00, 0x0100_2000, 0x0100_2100, 0x0100_2800, 0x0100_1400, 0x0100_1500, 0x0100_1500,
    0x0100_1700, 0x0100_4400, 0x0100_2700, 0x0e02_0302, 0x0e21_0302, 0x0e32_0302, 0x0e7c_0302, 0x0e9f_0302,
    0x0e0a_0302, 0x0e1a_0302, 0x0e2c_0302, 0x0e51_0302, 0x0e8a_0302, 0x0e99_0302, 0x0ea2_0302, 0x0ea6_0302,
];

/// The code points text compare orders by: width and kana type folded away, lower case, and the
/// expansions of linguistic compare. An unpaired surrogate stays as its unit.
fn fold(units: &[u16], logical: bool) -> Vec<u32> {
    let mut result = Vec::with_capacity(units.len());
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(value) => {
                let folded = fold_width_and_kana(value);
                // In Excel StrComp the composed voiced iteration mark compares
                // as the unvoiced mark. A following combining mark still sorts
                // after the single mark (smc8 ProbeKana, Excel build 20625).
                if !logical && folded == '\u{309e}' {
                    result.push(0x309d);
                    continue;
                }
                // A voiced or semi-voiced kana as its letter and combining mark, the one
                // spelling of its halfwidth, fullwidth and hiragana forms.
                if let Ok(unit) = u16::try_from(u32::from(folded))
                    && let Ok(index) = VOICED_KANA.binary_search_by_key(&unit, |&(from, ..)| from)
                {
                    let (_, letter, mark) = VOICED_KANA[index];
                    result.extend([u32::from(letter), u32::from(mark)]);
                    continue;
                }
                for lower in folded.to_lowercase() {
                    // Linguistic text compare expands these letters (`CompareString`).
                    let expansion = match lower {
                        '\u{e6}' => Some("ae"),
                        '\u{153}' => Some("oe"),
                        '\u{df}' => Some("ss"),
                        _ => None,
                    };
                    match expansion {
                        Some(text) => result.extend(text.chars().map(u32::from)),
                        None => result.push(u32::from(lower)),
                    }
                }
            }
            Err(value) => result.push(u32::from(value.unpaired_surrogate())),
        }
    }
    result
}

/// A fullwidth or halfwidth form as its ordinary character, and katakana as hiragana: text
/// compare ignores width and kana type (`NORM_IGNOREWIDTH | NORM_IGNOREKANATYPE`).
fn fold_width_and_kana(c: char) -> char {
    let mut point = u32::from(c);
    if let Ok(unit) = u16::try_from(point)
        && let Ok(index) = WIDTH_VARIANTS.binary_search_by_key(&unit, |&(from, _)| from)
    {
        point = u32::from(WIDTH_VARIANTS[index].1);
    }
    if matches!(point, 0x30A1..=0x30F6 | 0x30FD..=0x30FE) {
        point -= 0x60;
    }
    char::from_u32(point).unwrap_or(c)
}

/// The canonical decompositions (UnicodeData.txt, Unicode 16.0) of the voiced and semi-voiced
/// kana the width and kana-type fold leaves: hiragana, and the katakana VA, VI, VE and VO, which
/// have no hiragana (their letters WA, WI, WE and WO given as the hiragana they fold to). A
/// halfwidth katakana with its sound mark folds to the same letter and mark. Sorted by code unit.
#[rustfmt::skip]
const VOICED_KANA: [(u16, u16, u16); 31] = [
    (0x304C, 0x304B, 0x3099), (0x304E, 0x304D, 0x3099), (0x3050, 0x304F, 0x3099), (0x3052, 0x3051, 0x3099),
    (0x3054, 0x3053, 0x3099), (0x3056, 0x3055, 0x3099), (0x3058, 0x3057, 0x3099), (0x305A, 0x3059, 0x3099),
    (0x305C, 0x305B, 0x3099), (0x305E, 0x305D, 0x3099), (0x3060, 0x305F, 0x3099), (0x3062, 0x3061, 0x3099),
    (0x3065, 0x3064, 0x3099), (0x3067, 0x3066, 0x3099), (0x3069, 0x3068, 0x3099), (0x3070, 0x306F, 0x3099),
    (0x3071, 0x306F, 0x309A), (0x3073, 0x3072, 0x3099), (0x3074, 0x3072, 0x309A), (0x3076, 0x3075, 0x3099),
    (0x3077, 0x3075, 0x309A), (0x3079, 0x3078, 0x3099), (0x307A, 0x3078, 0x309A), (0x307C, 0x307B, 0x3099),
    (0x307D, 0x307B, 0x309A), (0x3094, 0x3046, 0x3099), (0x309E, 0x309D, 0x3099), (0x30F7, 0x308F, 0x3099),
    (0x30F8, 0x3090, 0x3099), (0x30F9, 0x3091, 0x3099), (0x30FA, 0x3092, 0x3099),
];

/// Unicode's `<wide>` and `<narrow>` compatibility mappings (UnicodeData.txt, Unicode 16.0): each
/// fullwidth or halfwidth form and the character it is a width variant of. Sorted by code unit.
#[rustfmt::skip]
const WIDTH_VARIANTS: [(u16, u16); 226] = [
    (0x3000, 0x0020), (0xFF01, 0x0021), (0xFF02, 0x0022), (0xFF03, 0x0023), (0xFF04, 0x0024), (0xFF05, 0x0025),
    (0xFF06, 0x0026), (0xFF07, 0x0027), (0xFF08, 0x0028), (0xFF09, 0x0029), (0xFF0A, 0x002A), (0xFF0B, 0x002B),
    (0xFF0C, 0x002C), (0xFF0D, 0x002D), (0xFF0E, 0x002E), (0xFF0F, 0x002F), (0xFF10, 0x0030), (0xFF11, 0x0031),
    (0xFF12, 0x0032), (0xFF13, 0x0033), (0xFF14, 0x0034), (0xFF15, 0x0035), (0xFF16, 0x0036), (0xFF17, 0x0037),
    (0xFF18, 0x0038), (0xFF19, 0x0039), (0xFF1A, 0x003A), (0xFF1B, 0x003B), (0xFF1C, 0x003C), (0xFF1D, 0x003D),
    (0xFF1E, 0x003E), (0xFF1F, 0x003F), (0xFF20, 0x0040), (0xFF21, 0x0041), (0xFF22, 0x0042), (0xFF23, 0x0043),
    (0xFF24, 0x0044), (0xFF25, 0x0045), (0xFF26, 0x0046), (0xFF27, 0x0047), (0xFF28, 0x0048), (0xFF29, 0x0049),
    (0xFF2A, 0x004A), (0xFF2B, 0x004B), (0xFF2C, 0x004C), (0xFF2D, 0x004D), (0xFF2E, 0x004E), (0xFF2F, 0x004F),
    (0xFF30, 0x0050), (0xFF31, 0x0051), (0xFF32, 0x0052), (0xFF33, 0x0053), (0xFF34, 0x0054), (0xFF35, 0x0055),
    (0xFF36, 0x0056), (0xFF37, 0x0057), (0xFF38, 0x0058), (0xFF39, 0x0059), (0xFF3A, 0x005A), (0xFF3B, 0x005B),
    (0xFF3C, 0x005C), (0xFF3D, 0x005D), (0xFF3E, 0x005E), (0xFF3F, 0x005F), (0xFF40, 0x0060), (0xFF41, 0x0061),
    (0xFF42, 0x0062), (0xFF43, 0x0063), (0xFF44, 0x0064), (0xFF45, 0x0065), (0xFF46, 0x0066), (0xFF47, 0x0067),
    (0xFF48, 0x0068), (0xFF49, 0x0069), (0xFF4A, 0x006A), (0xFF4B, 0x006B), (0xFF4C, 0x006C), (0xFF4D, 0x006D),
    (0xFF4E, 0x006E), (0xFF4F, 0x006F), (0xFF50, 0x0070), (0xFF51, 0x0071), (0xFF52, 0x0072), (0xFF53, 0x0073),
    (0xFF54, 0x0074), (0xFF55, 0x0075), (0xFF56, 0x0076), (0xFF57, 0x0077), (0xFF58, 0x0078), (0xFF59, 0x0079),
    (0xFF5A, 0x007A), (0xFF5B, 0x007B), (0xFF5C, 0x007C), (0xFF5D, 0x007D), (0xFF5E, 0x007E), (0xFF5F, 0x2985),
    (0xFF60, 0x2986), (0xFF61, 0x3002), (0xFF62, 0x300C), (0xFF63, 0x300D), (0xFF64, 0x3001), (0xFF65, 0x30FB),
    (0xFF66, 0x30F2), (0xFF67, 0x30A1), (0xFF68, 0x30A3), (0xFF69, 0x30A5), (0xFF6A, 0x30A7), (0xFF6B, 0x30A9),
    (0xFF6C, 0x30E3), (0xFF6D, 0x30E5), (0xFF6E, 0x30E7), (0xFF6F, 0x30C3), (0xFF70, 0x30FC), (0xFF71, 0x30A2),
    (0xFF72, 0x30A4), (0xFF73, 0x30A6), (0xFF74, 0x30A8), (0xFF75, 0x30AA), (0xFF76, 0x30AB), (0xFF77, 0x30AD),
    (0xFF78, 0x30AF), (0xFF79, 0x30B1), (0xFF7A, 0x30B3), (0xFF7B, 0x30B5), (0xFF7C, 0x30B7), (0xFF7D, 0x30B9),
    (0xFF7E, 0x30BB), (0xFF7F, 0x30BD), (0xFF80, 0x30BF), (0xFF81, 0x30C1), (0xFF82, 0x30C4), (0xFF83, 0x30C6),
    (0xFF84, 0x30C8), (0xFF85, 0x30CA), (0xFF86, 0x30CB), (0xFF87, 0x30CC), (0xFF88, 0x30CD), (0xFF89, 0x30CE),
    (0xFF8A, 0x30CF), (0xFF8B, 0x30D2), (0xFF8C, 0x30D5), (0xFF8D, 0x30D8), (0xFF8E, 0x30DB), (0xFF8F, 0x30DE),
    (0xFF90, 0x30DF), (0xFF91, 0x30E0), (0xFF92, 0x30E1), (0xFF93, 0x30E2), (0xFF94, 0x30E4), (0xFF95, 0x30E6),
    (0xFF96, 0x30E8), (0xFF97, 0x30E9), (0xFF98, 0x30EA), (0xFF99, 0x30EB), (0xFF9A, 0x30EC), (0xFF9B, 0x30ED),
    (0xFF9C, 0x30EF), (0xFF9D, 0x30F3), (0xFF9E, 0x3099), (0xFF9F, 0x309A), (0xFFA0, 0x3164), (0xFFA1, 0x3131),
    (0xFFA2, 0x3132), (0xFFA3, 0x3133), (0xFFA4, 0x3134), (0xFFA5, 0x3135), (0xFFA6, 0x3136), (0xFFA7, 0x3137),
    (0xFFA8, 0x3138), (0xFFA9, 0x3139), (0xFFAA, 0x313A), (0xFFAB, 0x313B), (0xFFAC, 0x313C), (0xFFAD, 0x313D),
    (0xFFAE, 0x313E), (0xFFAF, 0x313F), (0xFFB0, 0x3140), (0xFFB1, 0x3141), (0xFFB2, 0x3142), (0xFFB3, 0x3143),
    (0xFFB4, 0x3144), (0xFFB5, 0x3145), (0xFFB6, 0x3146), (0xFFB7, 0x3147), (0xFFB8, 0x3148), (0xFFB9, 0x3149),
    (0xFFBA, 0x314A), (0xFFBB, 0x314B), (0xFFBC, 0x314C), (0xFFBD, 0x314D), (0xFFBE, 0x314E), (0xFFC2, 0x314F),
    (0xFFC3, 0x3150), (0xFFC4, 0x3151), (0xFFC5, 0x3152), (0xFFC6, 0x3153), (0xFFC7, 0x3154), (0xFFCA, 0x3155),
    (0xFFCB, 0x3156), (0xFFCC, 0x3157), (0xFFCD, 0x3158), (0xFFCE, 0x3159), (0xFFCF, 0x315A), (0xFFD2, 0x315B),
    (0xFFD3, 0x315C), (0xFFD4, 0x315D), (0xFFD5, 0x315E), (0xFFD6, 0x315F), (0xFFD7, 0x3160), (0xFFDA, 0x3161),
    (0xFFDB, 0x3162), (0xFFDC, 0x3163), (0xFFE0, 0x00A2), (0xFFE1, 0x00A3), (0xFFE2, 0x00AC), (0xFFE3, 0x00AF),
    (0xFFE4, 0x00A6), (0xFFE5, 0x00A5), (0xFFE6, 0x20A9), (0xFFE8, 0x2502), (0xFFE9, 0x2190), (0xFFEA, 0x2191),
    (0xFFEB, 0x2192), (0xFFEC, 0x2193), (0xFFED, 0x25A0), (0xFFEE, 0x25CB),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Excel VBA's text compare (vra1's atlas run, text-edges.1880 to .1897): StrComp and
    /// `Option Compare Text` ignore width and kana type, and a character beyond the BMP sorts after
    /// U+FFFF (dc-759hh.4).
    #[test]
    fn text_compare_ignores_width_and_kana_type_as_excel_vba() {
        let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        for (left, right, text, order) in [
            ("\u{FF21}", "A", true, Ordering::Equal),
            ("\u{30AB}", "\u{304B}", true, Ordering::Equal),
            ("\u{FF76}", "\u{30AB}", true, Ordering::Equal),
            ("\u{1F600}", "\u{FFFF}", true, Ordering::Greater),
            ("\u{FF21}", "A", false, Ordering::Greater),
        ] {
            assert_eq!(
                compare_utf16(&units(left), &units(right), text),
                order,
                "{left:?} {right:?} text={text}"
            );
        }
    }

    /// The portable text compare (Linux, macOS) ignores width and kana type for voiced and
    /// semi-voiced kana too: halfwidth katakana with its separate (semi-)voiced sound mark,
    /// the precomposed fullwidth katakana, hiragana and a letter followed by the combining
    /// mark are one spelling, as `NORM_IGNOREWIDTH | NORM_IGNOREKANATYPE` make them on Windows
    /// (cvr1 12:19 finding 11). The marks still tell voiced kana from plain ones.
    #[test]
    fn text_compare_matches_excels_voiced_iteration_marks() {
        // Excel 16.0.20625.20174, smc8 ProbeKana under en-ZA.
        let voiced_katakana = [0x30fe];
        let voiced_hiragana = [0x309e];
        let unvoiced_katakana = [0x30fd];
        let unvoiced_hiragana = [0x309d];
        let decomposed = [0x309d, 0x3099];
        for (left, right, expected) in [
            (&voiced_katakana[..], &voiced_hiragana[..], Ordering::Equal),
            (&voiced_katakana, &decomposed, Ordering::Less),
            (&voiced_hiragana, &decomposed, Ordering::Less),
            (&unvoiced_katakana, &unvoiced_hiragana, Ordering::Equal),
            (&voiced_katakana, &unvoiced_katakana, Ordering::Equal),
        ] {
            assert_eq!(
                word_sort_key(left).cmp(&word_sort_key(right)),
                expected,
                "{left:x?} vs {right:x?}"
            );
            // The production route: CompareStringW on Windows, the sort key elsewhere.
            assert_eq!(
                compare_utf16(left, right, true),
                expected,
                "text compare {left:x?} vs {right:x?}"
            );
        }
        assert_eq!(
            compare_utf16(&voiced_katakana, &decomposed, false),
            Ordering::Greater
        );
    }

    #[test]
    fn portable_text_compare_ignores_width_of_voiced_kana() {
        let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        let portable = |left: &str, right: &str| {
            word_sort_key(&units(left)).cmp(&word_sort_key(&units(right)))
        };
        for spellings in [
            // GA
            &[
                "\u{FF76}\u{FF9E}",
                "\u{30AC}",
                "\u{304C}",
                "\u{30AB}\u{3099}",
                "\u{304B}\u{3099}",
            ][..],
            // PA
            &[
                "\u{FF8A}\u{FF9F}",
                "\u{30D1}",
                "\u{3071}",
                "\u{306F}\u{309A}",
            ],
            // VU
            &[
                "\u{FF73}\u{FF9E}",
                "\u{30F4}",
                "\u{3094}",
                "\u{3046}\u{3099}",
            ],
            // VA
            &["\u{FF9C}\u{FF9E}", "\u{30F7}", "\u{30EF}\u{3099}"],
            // In a word: GAKKOU
            &[
                "\u{FF76}\u{FF9E}\u{FF6F}\u{FF7A}\u{FF73}",
                "\u{30AC}\u{30C3}\u{30B3}\u{30A6}",
                "\u{304C}\u{3063}\u{3053}\u{3046}",
            ],
        ] {
            for left in spellings {
                for right in spellings {
                    assert_eq!(portable(left, right), Ordering::Equal, "{left:?} {right:?}");
                    assert_eq!(
                        compare_utf16(&units(left), &units(right), true),
                        Ordering::Equal,
                        "{left:?} {right:?}"
                    );
                }
            }
        }
        for (left, right) in [
            ("\u{304B}", "\u{304C}"),
            ("\u{FF76}", "\u{FF76}\u{FF9E}"),
            ("\u{306F}", "\u{3070}"),
            ("\u{3070}", "\u{3071}"),
            ("\u{FF8A}\u{FF9E}", "\u{FF8A}\u{FF9F}"),
        ] {
            assert_eq!(portable(left, right), Ordering::Less, "{left:?} {right:?}");
        }
    }

    /// Excel 16.0.20625 on Windows 11 (vbe2, cmp1.bas): StrCmpLogicalW's sign for each pair.
    #[test]
    fn logical_compare_orders_the_pairs_excel_measured() {
        let pairs = [
            ("a2", "a10"),
            ("a10", "a2"),
            ("a", "A"),
            ("abc", "ABD"),
            ("1.5", "1.10"),
            ("x01", "x1"),
            ("x001", "x01"),
            ("", "a"),
            ("a", ""),
            ("", ""),
            ("-1", "1"),
            ("1 2", "12"),
            ("a b", "ab"),
            ("\u{e9}", "f"),
            ("\u{e4}", "b"),
            ("Z", "\u{e4}"),
            ("_a", "a"),
            ("!a", "a"),
            ("a-b", "ab"),
            ("09", "9"),
            ("99999999999999999999", "1"),
            ("99999999999999999999", "99999999999999999998"),
            ("a1b2", "a1b10"),
            ("aa", "a"),
            (" a", "a"),
            ("\u{df}", "ss"),
            ("1a", "a1"),
            ("a\u{ff11}", "a2"),
            ("file(2)", "file(10)"),
            ("v1.2.10", "v1.2.9"),
            ("0", "00"),
            ("a0", "a00"),
            ("~", "a"),
            ("'a", "a"),
        ];
        let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        let signs: String = pairs
            .iter()
            .map(
                |(left, right)| match compare_logical_utf16(&units(left), &units(right)) {
                    Ordering::Less => '-',
                    Ordering::Equal => '0',
                    Ordering::Greater => '+',
                },
            )
            .collect();
        assert_eq!(signs, "-+0-----+0+----+--+-++-+-0---+++-+");
    }

    #[test]
    fn unicode_text_and_binary_keep_their_distinct_rules() {
        assert_eq!(compare_utf16(&[0xc5], &[0xe5], true), Ordering::Equal);
        assert_eq!(compare_utf16(&[0xc5], &[0xe5], false), Ordering::Less);
        assert_eq!(compare_utf16(&[0xd800], &[0xdc00], false), Ordering::Less);
        assert_eq!(
            compare_utf16(&[65, 0, 66], &[97, 0, 98], true),
            Ordering::Equal
        );
    }
}
