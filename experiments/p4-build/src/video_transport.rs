//! Bounded, authenticated JPEG datagrams for live camera preview.

use chacha20poly1305::{
    ChaCha20Poly1305, Nonce, Tag,
    aead::{AeadInPlace, KeyInit},
};

const MAGIC: &[u8; 4] = b"NJV1";
const HEADER_BYTES: usize = 13;
const TAG_BYTES: usize = 16;
const CHUNK_BYTES: usize = 1_100;
const MAX_FRAME_CHUNKS: usize = 48;
const HELLO: u8 = 1;
const JPEG_FRAGMENT: u8 = 2;

pub const MAX_DATAGRAM_BYTES: usize = HEADER_BYTES + CHUNK_BYTES + TAG_BYTES;

/// Authenticates and reassembles the newest JPEG frame from HA.
pub struct VideoReceiver {
    cipher: ChaCha20Poly1305,
    frame_id: Option<u32>,
    chunk_count: usize,
    received: [bool; MAX_FRAME_CHUNKS],
    received_count: usize,
    final_chunk_len: Option<usize>,
    frame_complete: bool,
    frame_buffer: Vec<u8>,
}

impl VideoReceiver {
    pub fn new(key: [u8; 32]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new((&key).into()),
            frame_id: None,
            chunk_count: 0,
            received: [false; MAX_FRAME_CHUNKS],
            received_count: 0,
            final_chunk_len: None,
            frame_complete: false,
            frame_buffer: Vec::new(),
        }
    }

    /// Create the authenticated, empty tablet-to-HA heartbeat packet.
    pub fn hello(&self, counter: u32) -> [u8; HEADER_BYTES + TAG_BYTES] {
        let header = make_header(HELLO, counter, 0, 0);
        let nonce = make_nonce(HELLO, counter, 0);
        let mut empty = [];
        let tag = self
            .cipher
            .encrypt_in_place_detached(Nonce::from_slice(&nonce), &header, &mut empty)
            .expect("empty ChaCha20-Poly1305 encryption cannot fail");
        let mut packet = [0_u8; HEADER_BYTES + TAG_BYTES];
        packet[..HEADER_BYTES].copy_from_slice(&header);
        packet[HEADER_BYTES..].copy_from_slice(&tag);
        packet
    }

    /// Verify and store a fragment, returning a complete JPEG exactly once.
    pub fn receive(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        if !(HEADER_BYTES + TAG_BYTES + 1..=MAX_DATAGRAM_BYTES).contains(&packet.len())
            || packet.get(..4)? != MAGIC
            || *packet.get(4)? != JPEG_FRAGMENT
        {
            return None;
        }

        let frame_id = u32::from_be_bytes(packet.get(5..9)?.try_into().ok()?);
        let index = usize::from(u16::from_be_bytes(packet.get(9..11)?.try_into().ok()?));
        let chunk_count = usize::from(u16::from_be_bytes(packet.get(11..13)?.try_into().ok()?));
        let encrypted_len = packet.len() - HEADER_BYTES - TAG_BYTES;
        if chunk_count == 0
            || chunk_count > MAX_FRAME_CHUNKS
            || index >= chunk_count
            || (index + 1 < chunk_count && encrypted_len != CHUNK_BYTES)
            || (index + 1 == chunk_count && !(1..=CHUNK_BYTES).contains(&encrypted_len))
        {
            return None;
        }

        let latest = self.frame_id;
        if latest.is_some_and(|current| frame_id < current)
            || latest == Some(frame_id) && self.frame_complete
            || latest == Some(frame_id) && chunk_count != self.chunk_count
        {
            return None;
        }

        let header = packet.get(..HEADER_BYTES)?;
        let nonce = make_nonce(JPEG_FRAGMENT, frame_id, u16::try_from(index).ok()?);
        let mut plaintext = [0_u8; CHUNK_BYTES];
        plaintext[..encrypted_len]
            .copy_from_slice(packet.get(HEADER_BYTES..HEADER_BYTES + encrypted_len)?);
        let tag = Tag::from_slice(packet.get(packet.len() - TAG_BYTES..)?);
        self.cipher
            .decrypt_in_place_detached(
                Nonce::from_slice(&nonce),
                header,
                &mut plaintext[..encrypted_len],
                tag,
            )
            .ok()?;

        if let Some(current) = latest {
            if frame_id == current && self.received[index] {
                return None;
            }
        }

        if latest.is_none_or(|current| frame_id > current) {
            self.frame_id = Some(frame_id);
            self.chunk_count = chunk_count;
            self.received = [false; MAX_FRAME_CHUNKS];
            self.received_count = 0;
            self.final_chunk_len = None;
            self.frame_complete = false;
            self.frame_buffer.resize(chunk_count * CHUNK_BYTES, 0);
        }

        let start = index * CHUNK_BYTES;
        self.frame_buffer[start..start + encrypted_len]
            .copy_from_slice(&plaintext[..encrypted_len]);
        self.received[index] = true;
        self.received_count += 1;
        if index + 1 == chunk_count {
            self.final_chunk_len = Some(encrypted_len);
        }

        if self.received_count != self.chunk_count {
            return None;
        }
        let final_chunk_len = self.final_chunk_len?;
        let frame_len = (self.chunk_count - 1) * CHUNK_BYTES + final_chunk_len;
        self.frame_buffer.truncate(frame_len);
        self.frame_complete = true;
        Some(std::mem::take(&mut self.frame_buffer))
    }
}

fn make_header(kind: u8, counter: u32, index: u16, count: u16) -> [u8; HEADER_BYTES] {
    let mut header = [0_u8; HEADER_BYTES];
    header[..4].copy_from_slice(MAGIC);
    header[4] = kind;
    header[5..9].copy_from_slice(&counter.to_be_bytes());
    header[9..11].copy_from_slice(&index.to_be_bytes());
    header[11..13].copy_from_slice(&count.to_be_bytes());
    header
}

fn make_nonce(kind: u8, counter: u32, index: u16) -> [u8; 12] {
    let mut nonce = [0_u8; 12];
    nonce[..4].copy_from_slice(MAGIC);
    nonce[4] = kind;
    nonce[5..9].copy_from_slice(&counter.to_be_bytes());
    nonce[9..11].copy_from_slice(&index.to_be_bytes());
    nonce[11] = 0;
    nonce
}

#[cfg(test)]
mod tests {
    use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce, aead::AeadInPlace};

    use super::{MAX_DATAGRAM_BYTES, VideoReceiver, make_header, make_nonce};

    fn fragment(key: &[u8; 32], frame: u32, index: u16, count: u16, data: &[u8]) -> Vec<u8> {
        let header = make_header(2, frame, index, count);
        let nonce = make_nonce(2, frame, index);
        let mut ciphertext = data.to_vec();
        let tag = ChaCha20Poly1305::new(key.into())
            .encrypt_in_place_detached(Nonce::from_slice(&nonce), &header, &mut ciphertext)
            .expect("valid fragment");
        let mut packet = header.to_vec();
        packet.extend_from_slice(&ciphertext);
        packet.extend_from_slice(&tag);
        packet
    }

    #[test]
    fn hello_matches_shared_wire_fixture() {
        let receiver = VideoReceiver::new([0x5a; 32]);
        assert_eq!(
            receiver.hello(0x0102_0304).as_slice(),
            &[
                0x4e, 0x4a, 0x56, 0x31, 0x01, 0x01, 0x02, 0x03, 0x04, 0x00, 0x00, 0x00, 0x00, 0x43,
                0x8f, 0x63, 0x60, 0x8f, 0xec, 0x3a, 0x72, 0xbc, 0x0c, 0x51, 0x3e, 0xc2, 0x74, 0x4c,
                0x37,
            ]
        );
    }

    #[test]
    fn receives_python_generated_fixture() {
        let key = [0x42; 32];
        let packet = [
            0x4e, 0x4a, 0x56, 0x31, 0x02, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x11,
            0xb6, 0x85, 0x36, 0x15, 0xd7, 0xb2, 0x4f, 0x70, 0xd4, 0x13, 0xb9, 0xc9, 0x6f, 0xa5,
            0xd8, 0xc9, 0x91, 0x82, 0x81,
        ];
        let frame = VideoReceiver::new(key)
            .receive(&packet)
            .expect("Python ChaCha20-Poly1305 packet");
        assert_eq!(frame, b"\xff\xd8\xff\xd9");
    }

    #[test]
    fn reorders_fragments_and_rejects_duplicates_and_replays() {
        let key = [0x42; 32];
        let mut receiver = VideoReceiver::new(key);
        let first = vec![0x11; 1_100];
        let second = vec![0x22; 1_100];
        let final_chunk = b"jpeg-tail";
        assert!(
            receiver
                .receive(&fragment(&key, 4, 2, 3, final_chunk))
                .is_none()
        );
        let first_packet = fragment(&key, 4, 0, 3, &first);
        assert!(receiver.receive(&first_packet).is_none());
        assert!(receiver.receive(&first_packet).is_none());
        let frame = receiver
            .receive(&fragment(&key, 4, 1, 3, &second))
            .expect("complete frame");
        assert_eq!(frame.len(), 2_200 + final_chunk.len());
        assert_eq!(&frame[..1_100], first.as_slice());
        assert_eq!(&frame[1_100..2_200], second.as_slice());
        assert_eq!(&frame[2_200..], final_chunk);
        assert!(receiver.receive(&fragment(&key, 4, 0, 3, &first)).is_none());
        assert!(receiver.receive(&fragment(&key, 3, 0, 1, b"old")).is_none());
    }

    #[test]
    fn higher_frame_discards_incomplete_and_malformed_packets_are_bounded() {
        let key = [0x27; 32];
        let mut receiver = VideoReceiver::new(key);
        assert!(
            receiver
                .receive(&fragment(&key, 10, 0, 2, &vec![1; 1_100]))
                .is_none()
        );
        assert!(
            receiver
                .receive(&fragment(&key, 11, 0, 1, b"new frame"))
                .is_some()
        );
        assert!(receiver.receive(&vec![0; MAX_DATAGRAM_BYTES + 1]).is_none());
        let mut tampered = fragment(&key, 12, 0, 1, b"frame");
        tampered[13] ^= 1;
        assert!(receiver.receive(&tampered).is_none());
        assert!(
            receiver
                .receive(&fragment(&key, 10, 1, 2, b"stale"))
                .is_none()
        );
    }
}
