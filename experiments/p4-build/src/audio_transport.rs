//! Authenticated, replay-protected PCM datagrams for Assist and intercom.

use sha2::{Digest, Sha256};

pub(crate) const PCM_BYTES_PER_FRAME: usize = 640;
const MAGIC: &[u8; 4] = b"NJA1";
const HEADER_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
const MAX_PAYLOAD_BYTES: usize = 1_280;

pub(crate) const UPLINK_PCM: u8 = 1;
pub(crate) const DOWNLINK_PCM: u8 = 2;
pub(crate) const HELLO: u8 = 3;
pub(crate) const END: u8 = 4;

fn hmac(key: &[u8; 32], data: &[u8]) -> [u8; 32] {
    let mut inner_pad = [0x36_u8; 64];
    let mut outer_pad = [0x5c_u8; 64];
    for (index, byte) in key.iter().enumerate() {
        inner_pad[index] ^= byte;
        outer_pad[index] ^= byte;
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(data);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_hash);
    outer.finalize().into()
}

pub(crate) fn encode(kind: u8, sequence: u32, payload: &[u8], key: &[u8; 32]) -> Option<Vec<u8>> {
    if !matches!(kind, UPLINK_PCM | DOWNLINK_PCM | HELLO | END)
        || payload.len() > MAX_PAYLOAD_BYTES
        || matches!(kind, HELLO | END) && !payload.is_empty()
    {
        return None;
    }
    let length = u16::try_from(payload.len()).ok()?;
    let mut packet = Vec::with_capacity(HEADER_BYTES + payload.len() + TAG_BYTES);
    packet.extend_from_slice(MAGIC);
    packet.push(kind);
    packet.push(0);
    packet.extend_from_slice(&sequence.to_be_bytes());
    packet.extend_from_slice(&length.to_be_bytes());
    packet.extend_from_slice(payload);
    let tag = hmac(key, &packet);
    packet.extend_from_slice(&tag[..TAG_BYTES]);
    Some(packet)
}

pub(crate) fn decode<'a>(
    expected_kind: u8,
    packet: &'a [u8],
    key: &[u8; 32],
    previous_sequence: Option<u32>,
) -> Option<(u32, &'a [u8])> {
    if packet.len() < HEADER_BYTES + TAG_BYTES
        || packet.get(..4)? != MAGIC
        || packet[4] != expected_kind
        || packet[5] != 0
    {
        return None;
    }
    let sequence = u32::from_be_bytes(packet.get(6..10)?.try_into().ok()?);
    if previous_sequence.is_some_and(|previous| sequence <= previous) {
        return None;
    }
    let length = usize::from(u16::from_be_bytes(packet.get(10..12)?.try_into().ok()?));
    if length > MAX_PAYLOAD_BYTES || packet.len() != HEADER_BYTES + length + TAG_BYTES {
        return None;
    }
    let (authenticated, received_tag) = packet.split_at(HEADER_BYTES + length);
    let expected_tag = hmac(key, authenticated);
    let difference = received_tag
        .iter()
        .zip(&expected_tag[..TAG_BYTES])
        .fold(0_u8, |accumulator, (left, right)| {
            accumulator | (left ^ right)
        });
    if difference != 0 {
        return None;
    }
    Some((sequence, &authenticated[HEADER_BYTES..]))
}

#[cfg(test)]
mod tests {
    use super::{decode, encode, DOWNLINK_PCM, END, HELLO, MAX_PAYLOAD_BYTES, UPLINK_PCM};

    #[test]
    fn authenticated_packet_round_trips_and_replay_is_rejected() {
        let key = [0x5a; 32];
        let packet = encode(UPLINK_PCM, 4, b"pcm", &key).expect("valid packet");
        assert_eq!(
            decode(UPLINK_PCM, &packet, &key, None),
            Some((4, b"pcm".as_slice()))
        );
        assert!(decode(UPLINK_PCM, &packet, &key, Some(4)).is_none());
        assert!(decode(DOWNLINK_PCM, &packet, &key, None).is_none());
    }

    #[test]
    fn tampering_wrong_keys_and_oversize_are_rejected() {
        let key = [7; 32];
        let mut packet = encode(DOWNLINK_PCM, 1, b"audio", &key).expect("valid packet");
        packet[12] ^= 1;
        assert!(decode(DOWNLINK_PCM, &packet, &key, None).is_none());
        assert!(decode(DOWNLINK_PCM, &packet, &[8; 32], None).is_none());
        assert!(encode(UPLINK_PCM, 1, &vec![0; MAX_PAYLOAD_BYTES + 1], &key).is_none());
        assert!(encode(HELLO, 1, b"not empty", &key).is_none());
        assert!(encode(END, 2, b"", &key).is_some());
    }
}
