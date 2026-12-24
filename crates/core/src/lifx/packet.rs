//! LIFX LAN protocol packets: the 36-byte header and the few messages we use.
//! Layouts follow lan.developer.lifx.com (packet contents, field types);
//! everything is little-endian.

use serde::{Deserialize, Serialize};

/// The port bulbs listen on unless their `StateService` says otherwise.
pub const PORT: u16 = 56700;
const HEADER: usize = 36;

pub type Serial = [u8; 6];

/// Hue, saturation, brightness and kelvin, each as the protocol's 16-bit value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hsbk {
    pub hue: u16,
    pub saturation: u16,
    pub brightness: u16,
    pub kelvin: u16,
}

impl Hsbk {
    fn write(&self, out: &mut Vec<u8>) {
        for v in [self.hue, self.saturation, self.brightness, self.kelvin] {
            out.extend(v.to_le_bytes());
        }
    }

    fn read(b: &[u8]) -> Self {
        Self {
            hue: u16_at(b, 0),
            saturation: u16_at(b, 2),
            brightness: u16_at(b, 4),
            kelvin: u16_at(b, 6),
        }
    }
}

/// Hue and saturation of `#rrggbb` in protocol units; `None` for anything else
/// (such as `keep`). Brightness comes from the state settings, not the colour.
pub fn hex_to_hue_sat(hex: &str) -> Option<(u16, u16)> {
    let digits = hex.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rgb = u32::from_str_radix(digits, 16).ok()?;
    let [r, g, b] = [16, 8, 0].map(|shift| f64::from((rgb >> shift) & 0xff));
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let span = max - min;
    if span == 0.0 {
        return Some((0, 0));
    }
    let degrees = 60.0
        * if max == r {
            ((g - b) / span).rem_euclid(6.0)
        } else if max == g {
            (b - r) / span + 2.0
        } else {
            (r - g) / span + 4.0
        };
    // The documented scaling: 0x10000 * hue / 360, wrapped; 0xFFFF * saturation.
    let hue = (65536.0 * degrees / 360.0) as u32 % 0x10000;
    Some((hue as u16, (65535.0 * span / max).round() as u16))
}

/// The header fields that vary. Protocol 1024, addressable and origin 0 are fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Header {
    /// Set for a message to every device (discovery); the target is then zero.
    pub tagged: bool,
    /// Ours, echoed in replies. 0 and 1 are reserved.
    pub source: u32,
    pub target: Serial,
    pub res_required: bool,
    pub ack_required: bool,
    /// Echoed in replies: pairs an answer with its request.
    pub sequence: u8,
}

pub const SINE: u8 = 1;
pub const PULSE: u8 = 4;

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    GetService,
    StateService {
        service: u8,
        port: u32,
    },
    GetVersion,
    StateVersion {
        vendor: u32,
        product: u32,
    },
    Acknowledgement,
    GetColor,
    SetColor {
        color: Hsbk,
        duration_ms: u32,
    },
    /// The bulb animates by itself between its current colour and `color`.
    SetWaveform {
        /// Go back to the colour from before once the cycles are over.
        transient: bool,
        color: Hsbk,
        period_ms: u32,
        cycles: f32,
        /// For `PULSE`: -32768..32767 maps to 0..1, and `color` is shown for
        /// the first `1 - that` of each period. 0 is half and half.
        skew_ratio: i16,
        waveform: u8,
    },
    LightState {
        color: Hsbk,
        power: u16,
        label: String,
    },
    /// 0 is off, 65535 is on.
    SetLightPower {
        level: u16,
        duration_ms: u32,
    },
    StateLightPower {
        level: u16,
    },
}

impl Message {
    pub fn kind(&self) -> u16 {
        match self {
            Self::GetService => 2,
            Self::StateService { .. } => 3,
            Self::GetVersion => 32,
            Self::StateVersion { .. } => 33,
            Self::Acknowledgement => 45,
            Self::GetColor => 101,
            Self::SetColor { .. } => 102,
            Self::SetWaveform { .. } => 103,
            Self::LightState { .. } => 107,
            Self::SetLightPower { .. } => 117,
            Self::StateLightPower { .. } => 118,
        }
    }

    fn payload(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::GetService | Self::GetVersion | Self::Acknowledgement | Self::GetColor => {}
            Self::StateService { service, port } => {
                out.push(*service);
                out.extend(port.to_le_bytes());
            }
            Self::StateVersion { vendor, product } => {
                out.extend(vendor.to_le_bytes());
                out.extend(product.to_le_bytes());
                out.extend([0; 4]);
            }
            Self::SetColor { color, duration_ms } => {
                out.push(0);
                color.write(&mut out);
                out.extend(duration_ms.to_le_bytes());
            }
            Self::SetWaveform {
                transient,
                color,
                period_ms,
                cycles,
                skew_ratio,
                waveform,
            } => {
                out.extend([0, u8::from(*transient)]);
                color.write(&mut out);
                out.extend(period_ms.to_le_bytes());
                out.extend(cycles.to_le_bytes());
                out.extend(skew_ratio.to_le_bytes());
                out.push(*waveform);
            }
            Self::LightState {
                color,
                power,
                label,
            } => {
                color.write(&mut out);
                out.extend([0; 2]);
                out.extend(power.to_le_bytes());
                let mut text = [0u8; 32];
                let bytes = label.as_bytes();
                let len = bytes.len().min(32);
                text[..len].copy_from_slice(&bytes[..len]);
                out.extend(text);
                out.extend([0; 8]);
            }
            Self::SetLightPower { level, duration_ms } => {
                out.extend(level.to_le_bytes());
                out.extend(duration_ms.to_le_bytes());
            }
            Self::StateLightPower { level } => out.extend(level.to_le_bytes()),
        }
        out
    }

    /// `None` for a message we do not use or a payload that is too short.
    fn parse(kind: u16, p: &[u8]) -> Option<Self> {
        let long_enough = |n: usize| (p.len() >= n).then_some(());
        Some(match kind {
            2 => Self::GetService,
            3 => {
                long_enough(5)?;
                Self::StateService {
                    service: p[0],
                    port: u32_at(p, 1),
                }
            }
            32 => Self::GetVersion,
            33 => {
                long_enough(8)?;
                Self::StateVersion {
                    vendor: u32_at(p, 0),
                    product: u32_at(p, 4),
                }
            }
            45 => Self::Acknowledgement,
            101 => Self::GetColor,
            102 => {
                long_enough(13)?;
                Self::SetColor {
                    color: Hsbk::read(&p[1..]),
                    duration_ms: u32_at(p, 9),
                }
            }
            103 => {
                long_enough(21)?;
                Self::SetWaveform {
                    transient: p[1] != 0,
                    color: Hsbk::read(&p[2..]),
                    period_ms: u32_at(p, 10),
                    cycles: f32::from_le_bytes([p[14], p[15], p[16], p[17]]),
                    skew_ratio: i16::from_le_bytes([p[18], p[19]]),
                    waveform: p[20],
                }
            }
            107 => {
                long_enough(44)?;
                // The label may fill all 32 bytes without a closing NUL.
                let text = &p[12..44];
                let end = text.iter().position(|b| *b == 0).unwrap_or(32);
                Self::LightState {
                    color: Hsbk::read(p),
                    power: u16_at(p, 10),
                    label: String::from_utf8_lossy(&text[..end]).into_owned(),
                }
            }
            117 => {
                long_enough(6)?;
                Self::SetLightPower {
                    level: u16_at(p, 0),
                    duration_ms: u32_at(p, 2),
                }
            }
            118 => {
                long_enough(2)?;
                Self::StateLightPower {
                    level: u16_at(p, 0),
                }
            }
            _ => return None,
        })
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub fn encode(header: &Header, message: &Message) -> Vec<u8> {
    let payload = message.payload();
    let mut out = Vec::with_capacity(HEADER + payload.len());
    // Frame header: size, then protocol 1024 (12 bits), addressable, tagged, origin 0.
    out.extend(((HEADER + payload.len()) as u16).to_le_bytes());
    out.extend((1024u16 | 1 << 12 | u16::from(header.tagged) << 13).to_le_bytes());
    out.extend(header.source.to_le_bytes());
    // Frame address: target (6 bytes of 8), 6 reserved, flags, sequence.
    out.extend(header.target);
    out.extend([0; 8]);
    out.push(u8::from(header.res_required) | u8::from(header.ack_required) << 1);
    out.push(header.sequence);
    // Protocol header: 8 reserved, type, 2 reserved.
    out.extend([0; 8]);
    out.extend(message.kind().to_le_bytes());
    out.extend([0; 2]);
    out.extend(payload);
    out
}

/// `None` for anything that is not a well-formed packet. A message type we do
/// not use decodes to its header alone.
pub fn decode(bytes: &[u8]) -> Option<(Header, Option<Message>)> {
    if bytes.len() < HEADER || usize::from(u16_at(bytes, 0)) != bytes.len() {
        return None;
    }
    let frame = u16_at(bytes, 2);
    if frame & 0x0fff != 1024 || frame & 1 << 12 == 0 {
        return None;
    }
    let header = Header {
        tagged: frame & 1 << 13 != 0,
        source: u32_at(bytes, 4),
        target: bytes[8..14].try_into().ok()?,
        res_required: bytes[22] & 1 != 0,
        ack_required: bytes[22] & 2 != 0,
        sequence: bytes[23],
    };
    Some((header, Message::parse(u16_at(bytes, 32), &bytes[HEADER..])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    const BULB: Serial = [0xd0, 0x73, 0xd5, 0x00, 0x13, 0x37];
    const GREEN: Hsbk = Hsbk {
        hue: 21845,
        saturation: 65535,
        brightness: 65535,
        kelvin: 3500,
    };

    /// The worked example of the "Encoding a packet" page: full green, source 2,
    /// sequence 1, acknowledgement wanted.
    #[test]
    fn set_color_matches_the_documented_bytes() {
        let header = Header {
            source: 2,
            target: BULB,
            ack_required: true,
            sequence: 1,
            ..Default::default()
        };
        let message = Message::SetColor {
            color: GREEN,
            duration_ms: 0,
        };
        let documented = hex("3100001402000000 d073d50013370000 0000000000000201
             0000000000000000 66000000 00 5555 ffff ffff ac0d 00000000");
        assert_eq!(documented.len(), 49);
        assert_eq!(encode(&header, &message), documented);
        assert_eq!(decode(&documented), Some((header, Some(message))));
        assert_eq!(hex_to_hue_sat("#00ff00"), Some((21845, 65535)));
    }

    /// The header example of the "Decoding a packet" page: a GetPower (20),
    /// which we do not use, so only the header comes back. (Its flags byte is
    /// 07: a reserved bit is set besides the two we read.)
    #[test]
    fn documented_header_decodes() {
        let bytes =
            hex("2400001400034746 d073d50013370000 0000000000000701 0000000000000000 14000000");
        let (header, message) = decode(&bytes).unwrap();
        assert_eq!(
            header,
            Header {
                tagged: false,
                source: 1179058944,
                target: BULB,
                res_required: true,
                ack_required: true,
                sequence: 1,
            }
        );
        assert_eq!(message, None);
    }

    #[test]
    fn discovery_is_tagged_with_a_zero_target() {
        let header = Header {
            tagged: true,
            source: 2,
            ..Default::default()
        };
        let bytes = encode(&header, &Message::GetService);
        assert_eq!(
            bytes,
            hex("2400003402000000 0000000000000000 0000000000000000 0000000000000000 02000000")
        );
    }

    /// Field by field against the SetWaveform table: reserved, transient, HSBK,
    /// period, cycles (float), skew ratio (signed), waveform.
    #[test]
    fn set_waveform_layout() {
        let message = Message::SetWaveform {
            transient: true,
            color: GREEN,
            period_ms: 4000,
            cycles: 2.5,
            skew_ratio: -16383,
            waveform: PULSE,
        };
        let bytes = encode(&Header::default(), &message);
        assert_eq!(bytes.len(), 57);
        assert_eq!(bytes[..2], [57, 0]);
        assert_eq!(bytes[32..34], [103, 0]);
        assert_eq!(
            bytes[36..],
            hex("00 01 5555 ffff ffff ac0d a00f0000 00002040 01c0 04")
        );
        assert_eq!(decode(&bytes).unwrap().1, Some(message));
    }

    #[test]
    fn light_state_and_the_small_messages_round_trip() {
        let state = Message::LightState {
            color: GREEN,
            power: 65535,
            label: "Desk".into(),
        };
        let bytes = encode(&Header::default(), &state);
        assert_eq!(bytes.len(), 88);
        // hue .. kelvin, 2 reserved, power, label at 12, 8 reserved at the end.
        assert_eq!(bytes[36..48], hex("5555 ffff ffff ac0d 0000 ffff"));
        assert_eq!(bytes[48..53], *b"Desk\0");
        for message in [
            state,
            Message::LightState {
                color: GREEN,
                power: 0,
                label: "x".repeat(32), // no closing NUL
            },
            Message::StateService {
                service: 1,
                port: 56700,
            },
            Message::StateVersion {
                vendor: 1,
                product: 27,
            },
            Message::SetLightPower {
                level: 65535,
                duration_ms: 400,
            },
            Message::StateLightPower { level: 0 },
            Message::Acknowledgement,
            Message::GetColor,
            Message::GetVersion,
        ] {
            let bytes = encode(&Header::default(), &message);
            assert_eq!(decode(&bytes).unwrap().1, Some(message));
        }
        let power = encode(
            &Header::default(),
            &Message::SetLightPower {
                level: 65535,
                duration_ms: 400,
            },
        );
        assert_eq!(power[36..], hex("ffff 90010000"));
        let service = encode(
            &Header::default(),
            &Message::StateService {
                service: 1,
                port: 56700,
            },
        );
        assert_eq!(service[36..], hex("01 7cdd0000"));
    }

    #[test]
    fn malformed_packets_are_rejected() {
        let good = encode(&Header::default(), &Message::GetColor);
        assert!(decode(&good[..35]).is_none(), "short");
        let mut wrong_size = good.clone();
        wrong_size[0] = 40;
        assert!(decode(&wrong_size).is_none());
        let mut wrong_protocol = good.clone();
        wrong_protocol[2] = 1;
        assert!(decode(&wrong_protocol).is_none());
        // A known type with a payload that is too short: header only.
        let mut truncated = encode(&Header::default(), &Message::Acknowledgement);
        truncated[32] = 107;
        assert_eq!(decode(&truncated).unwrap().1, None);
    }

    #[test]
    fn colours_convert_to_hue_and_saturation() {
        assert_eq!(hex_to_hue_sat("#ff0000"), Some((0, 65535)));
        assert_eq!(hex_to_hue_sat("#0000ff"), Some((43690, 65535)));
        assert_eq!(hex_to_hue_sat("#ffffff"), Some((0, 0)));
        assert_eq!(hex_to_hue_sat("#ff8080").unwrap().1, 32639);
        assert_eq!(hex_to_hue_sat("keep"), None);
        assert_eq!(hex_to_hue_sat("#12345"), None);
    }
}
