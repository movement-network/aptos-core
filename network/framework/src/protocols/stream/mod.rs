// Copyright © Aptos Foundation
// SPDX-License-Identifier: Apache-2.0

use crate::protocols::wire::messaging::v1::{MultiplexMessage, NetworkMessage};
use anyhow::{bail, ensure};
use aptos_channels::Sender;
use aptos_id_generator::{IdGenerator, U32IdGenerator};
use futures_util::SinkExt;
#[cfg(any(test, feature = "fuzzing"))]
use proptest_derive::Arbitrary;
use serde::{Deserialize, Serialize};
use std::fmt::Debug;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(any(test, feature = "fuzzing"), derive(Arbitrary))]
pub enum StreamMessage {
    Header(StreamHeader),
    Fragment(StreamFragment),
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(any(test, feature = "fuzzing"), derive(Arbitrary))]
pub struct StreamHeader {
    pub request_id: u32,
    pub num_fragments: u8,
    /// original message with chunked raw data
    pub message: NetworkMessage,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(any(test, feature = "fuzzing"), derive(Arbitrary))]
pub struct StreamFragment {
    pub request_id: u32,
    pub fragment_id: u8,
    #[serde(with = "serde_bytes")]
    pub raw_data: Vec<u8>,
}

impl Debug for StreamHeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "StreamHeader {{ request_id: {}, num_fragments: {}, message: {:?} }}",
            self.request_id, self.num_fragments, self.message
        )
    }
}

impl Debug for StreamFragment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "StreamFragment {{ request_id: {}, fragment_id: {}, size: {} }}",
            self.request_id,
            self.fragment_id,
            self.raw_data.len()
        )
    }
}

pub struct InboundStreamBuffer {
    stream: Option<InboundStream>,
    max_fragments: usize,
}

impl InboundStreamBuffer {
    pub fn new(max_fragments: usize) -> Self {
        Self {
            stream: None,
            max_fragments,
        }
    }

    pub fn new_stream(&mut self, header: StreamHeader) -> anyhow::Result<()> {
        if let Some(old) = self
            .stream
            .replace(InboundStream::new(header, self.max_fragments)?)
        {
            bail!("Discard existing stream {}", old.request_id)
        } else {
            Ok(())
        }
    }

    pub fn append_fragment(
        &mut self,
        fragment: StreamFragment,
    ) -> anyhow::Result<Option<NetworkMessage>> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("No stream exist"))?;
        let stream_end = stream.append_fragment(fragment)?;
        if stream_end {
            Ok(Some(self.stream.take().unwrap().message))
        } else {
            Ok(None)
        }
    }
}

pub struct InboundStream {
    request_id: u32,
    num_fragments: u8,
    current_fragment_id: u8,
    message: NetworkMessage,
}

impl InboundStream {
    fn new(header: StreamHeader, max_fragments: usize) -> anyhow::Result<Self> {
        ensure!(
            !matches!(header.message, NetworkMessage::Error(_)),
            "Error message is not expected for stream"
        );
        ensure!(
            header.num_fragments > 0,
            "Stream header must have at least one fragment"
        );
        ensure!(
            header.num_fragments as usize <= max_fragments,
            "Stream header exceeds max fragments limit"
        );
        Ok(Self {
            request_id: header.request_id,
            num_fragments: header.num_fragments,
            current_fragment_id: 0,
            message: header.message,
        })
    }

    fn append_fragment(&mut self, mut fragment: StreamFragment) -> anyhow::Result<bool> {
        ensure!(
            self.request_id == fragment.request_id,
            "Stream fragment from a different request"
        );
        ensure!(
            self.current_fragment_id < self.num_fragments,
            "Stream already received all {} fragments",
            self.num_fragments
        );
        let next_fragment_id = self
            .current_fragment_id
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("Stream fragment id overflowed"))?;
        ensure!(
            next_fragment_id == fragment.fragment_id,
            "Unexpected fragment id, expected {}, got {}",
            next_fragment_id,
            fragment.fragment_id
        );
        self.current_fragment_id = next_fragment_id;
        let raw_data = &mut fragment.raw_data;
        match &mut self.message {
            NetworkMessage::Error(_) => panic!("StreamHeader with Error should be rejected"),
            NetworkMessage::RpcRequest(request) => request.raw_request.append(raw_data),
            NetworkMessage::RpcResponse(response) => response.raw_response.append(raw_data),
            NetworkMessage::DirectSendMsg(message) => message.raw_msg.append(raw_data),
        }
        Ok(self.current_fragment_id == self.num_fragments)
    }
}

pub struct OutboundStream {
    request_id_gen: U32IdGenerator,
    max_frame_size: usize,
    max_message_size: usize,
    stream_tx: Sender<MultiplexMessage>,
}

impl OutboundStream {
    pub fn new(
        max_frame_size: usize,
        max_message_size: usize,
        stream_tx: Sender<MultiplexMessage>,
    ) -> Self {
        // some buffer for headers
        let max_frame_size = max_frame_size - 64;
        assert!(
            max_frame_size * u8::MAX as usize >= max_message_size,
            "Stream only supports maximum 255 chunks, frame size {}, message size {}",
            max_frame_size,
            max_message_size
        );
        Self {
            request_id_gen: U32IdGenerator::new(),
            max_frame_size,
            max_message_size,
            stream_tx,
        }
    }

    pub fn should_stream(&self, message: &NetworkMessage) -> bool {
        message.data_len() > self.max_frame_size
    }

    pub async fn stream_message(&mut self, mut message: NetworkMessage) -> anyhow::Result<()> {
        ensure!(
            message.data_len() <= self.max_message_size,
            "Message length {} exceed size limit {}",
            message.data_len(),
            self.max_message_size,
        );
        ensure!(
            message.data_len() > self.max_frame_size,
            "Message length {} does not exceed frame size {}, should not go through stream",
            message.data_len(),
            self.max_frame_size,
        );
        let request_id = self.request_id_gen.next();
        let rest = match &mut message {
            NetworkMessage::Error(_) => {
                unreachable!("NetworkMessage::Error should always fit in a single frame")
            },
            NetworkMessage::RpcRequest(request) => {
                request.raw_request.split_off(self.max_frame_size)
            },
            NetworkMessage::RpcResponse(response) => {
                response.raw_response.split_off(self.max_frame_size)
            },
            NetworkMessage::DirectSendMsg(message) => {
                message.raw_msg.split_off(self.max_frame_size)
            },
        };
        let chunks = rest.chunks(self.max_frame_size);
        ensure!(
            chunks.len() <= u8::MAX as usize,
            "Number of fragments overflowed"
        );
        let header = StreamMessage::Header(StreamHeader {
            request_id,
            num_fragments: chunks.len() as u8,
            message,
        });
        self.stream_tx
            .send(MultiplexMessage::Stream(header))
            .await?;
        for (index, chunk) in chunks.enumerate() {
            let message = StreamMessage::Fragment(StreamFragment {
                request_id,
                fragment_id: index as u8 + 1,
                raw_data: Vec::from(chunk),
            });
            self.stream_tx
                .send(MultiplexMessage::Stream(message))
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::{protocols::wire::messaging::v1::DirectSendMsg, ProtocolId};

    const MAX_FRAGMENTS: usize = 16;

    fn header(request_id: u32, num_fragments: u8) -> StreamHeader {
        StreamHeader {
            request_id,
            num_fragments,
            message: NetworkMessage::DirectSendMsg(DirectSendMsg {
                protocol_id: ProtocolId::MempoolDirectSend,
                priority: 0,
                raw_msg: vec![0],
            }),
        }
    }

    fn fragment(request_id: u32, fragment_id: u8) -> StreamFragment {
        StreamFragment {
            request_id,
            fragment_id,
            raw_data: vec![fragment_id],
        }
    }

    #[test]
    fn zero_fragment_header_is_rejected() {
        let mut buffer = InboundStreamBuffer::new(MAX_FRAGMENTS);
        assert!(buffer.new_stream(header(1, 0)).is_err());

        // The rejected header left no stream behind, so every fragment is refused as having
        // no stream to join; none is buffered. (The u8 counter overflow inside a stream is
        // covered by full_u8_stream_does_not_overflow.)
        for fragment_id in 0..=u8::MAX {
            assert!(buffer.append_fragment(fragment(1, fragment_id)).is_err());
        }
        assert!(buffer.append_fragment(fragment(1, 1)).is_err());
    }

    #[test]
    fn header_above_max_fragments_is_rejected() {
        let mut buffer = InboundStreamBuffer::new(MAX_FRAGMENTS);
        assert!(buffer
            .new_stream(header(1, MAX_FRAGMENTS as u8 + 1))
            .is_err());
    }

    #[test]
    fn stream_completes_after_num_fragments() {
        let mut buffer = InboundStreamBuffer::new(MAX_FRAGMENTS);
        buffer.new_stream(header(1, 3)).unwrap();
        assert!(buffer.append_fragment(fragment(1, 1)).unwrap().is_none());
        assert!(buffer.append_fragment(fragment(1, 2)).unwrap().is_none());
        let message = buffer.append_fragment(fragment(1, 3)).unwrap().unwrap();
        match message {
            NetworkMessage::DirectSendMsg(msg) => assert_eq!(msg.raw_msg, vec![0, 1, 2, 3]),
            other => panic!("unexpected message {:?}", other),
        }
        // The completed stream is removed; a further fragment is an error.
        assert!(buffer.append_fragment(fragment(1, 4)).is_err());
    }

    #[test]
    fn extra_fragment_beyond_num_fragments_is_rejected() {
        let mut stream = InboundStream::new(header(1, 2), MAX_FRAGMENTS).unwrap();
        assert!(!stream.append_fragment(fragment(1, 1)).unwrap());
        assert!(stream.append_fragment(fragment(1, 2)).unwrap());
        assert!(stream.append_fragment(fragment(1, 3)).is_err());
    }

    #[test]
    fn full_u8_stream_does_not_overflow() {
        let max = u8::MAX as usize;
        let mut stream = InboundStream::new(header(1, u8::MAX), max).unwrap();
        for fragment_id in 1..u8::MAX {
            assert!(!stream.append_fragment(fragment(1, fragment_id)).unwrap());
        }
        assert!(stream.append_fragment(fragment(1, u8::MAX)).unwrap());
        // current_fragment_id is now u8::MAX; another fragment must be an
        // error, not an arithmetic overflow panic.
        assert!(stream.append_fragment(fragment(1, 0)).is_err());
        assert!(stream.append_fragment(fragment(1, u8::MAX)).is_err());
    }

    fn direct_send(len: usize) -> NetworkMessage {
        NetworkMessage::DirectSendMsg(DirectSendMsg {
            protocol_id: ProtocolId::MempoolDirectSend,
            priority: 0,
            raw_msg: (0..len).map(|i| i as u8).collect(),
        })
    }

    // 128-byte frames minus the 64-byte header allowance leave 64 data bytes per frame.
    const FRAME_SIZE: usize = 128;
    const FRAME_DATA: usize = FRAME_SIZE - 64;

    /// A message that fits in one frame must not be streamed: splitting it would leave no data
    /// for fragments and produce a header that declares zero fragments.
    #[test]
    fn outbound_rejects_message_that_fits_in_one_frame() {
        // Keep the receiver alive: if it were dropped, a send would fail and stream_message
        // would return an error for the wrong reason.
        let (stream_tx, _stream_rx) = aptos_channels::new_test(16);
        let mut outbound = OutboundStream::new(FRAME_SIZE, FRAME_DATA * 255, stream_tx);
        let message = direct_send(FRAME_DATA);
        assert!(!outbound.should_stream(&message));
        let error = futures::executor::block_on(outbound.stream_message(message)).unwrap_err();
        assert!(
            error.to_string().contains("does not exceed frame size"),
            "unexpected error: {}",
            error
        );
    }

    /// One byte over the frame size streams as a header and a single one-byte fragment, which
    /// the receiver reassembles into the original message.
    #[test]
    fn outbound_message_one_byte_over_frame_streams_one_fragment() {
        use futures::StreamExt;

        let (stream_tx, stream_rx) = aptos_channels::new_test(16);
        let mut outbound = OutboundStream::new(FRAME_SIZE, FRAME_DATA * 255, stream_tx);
        let message = direct_send(FRAME_DATA + 1);
        assert!(outbound.should_stream(&message));
        futures::executor::block_on(outbound.stream_message(message.clone())).unwrap();
        drop(outbound);

        let sent = futures::executor::block_on(stream_rx.collect::<Vec<_>>());
        assert_eq!(sent.len(), 2);
        let mut buffer = InboundStreamBuffer::new(MAX_FRAGMENTS);
        let mut reassembled = None;
        for multiplex_message in sent {
            match multiplex_message {
                MultiplexMessage::Stream(StreamMessage::Header(header)) => {
                    assert_eq!(header.num_fragments, 1);
                    buffer.new_stream(header).unwrap();
                },
                MultiplexMessage::Stream(StreamMessage::Fragment(fragment)) => {
                    assert_eq!(fragment.fragment_id, 1);
                    assert_eq!(fragment.raw_data.len(), 1);
                    reassembled = buffer.append_fragment(fragment).unwrap();
                },
                other => panic!("unexpected message {:?}", other),
            }
        }
        assert_eq!(reassembled, Some(message));
    }

    #[test]
    fn out_of_order_and_foreign_fragments_are_rejected() {
        let mut stream = InboundStream::new(header(1, 3), MAX_FRAGMENTS).unwrap();
        assert!(stream.append_fragment(fragment(1, 2)).is_err());
        assert!(stream.append_fragment(fragment(2, 1)).is_err());
        assert!(!stream.append_fragment(fragment(1, 1)).unwrap());
    }
}
