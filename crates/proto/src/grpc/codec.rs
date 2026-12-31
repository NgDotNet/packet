//! tonic codecs for dynamic and hand-written prost messages.
use prost_reflect::{DynamicMessage, MessageDescriptor};
use std::marker::PhantomData;
use tonic::Status;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};

pub struct ProstEncoder<T>(PhantomData<fn(T)>);
impl<T: prost::Message> Encoder for ProstEncoder<T> {
    type Item = T;
    type Error = Status;
    fn encode(&mut self, item: T, dst: &mut EncodeBuf<'_>) -> Result<(), Status> {
        item.encode(dst).map_err(|e| Status::internal(format!("cannot encode: {e}")))
    }
}

pub struct DynamicDecoder(MessageDescriptor);
impl Decoder for DynamicDecoder {
    type Item = DynamicMessage;
    type Error = Status;
    fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<DynamicMessage>, Status> {
        DynamicMessage::decode(self.0.clone(), src).map(Some).map_err(|e| Status::internal(format!("cannot decode: {e}")))
    }
}

pub struct DynamicCodec(MessageDescriptor);
impl DynamicCodec {
    pub fn new(output: MessageDescriptor) -> Self { Self(output) }
}
impl Codec for DynamicCodec {
    type Encode = DynamicMessage;
    type Decode = DynamicMessage;
    type Encoder = ProstEncoder<DynamicMessage>;
    type Decoder = DynamicDecoder;
    fn encoder(&mut self) -> Self::Encoder { ProstEncoder(PhantomData) }
    fn decoder(&mut self) -> Self::Decoder { DynamicDecoder(self.0.clone()) }
}

pub struct ProstDecoder<T>(PhantomData<fn() -> T>);
impl<T: prost::Message + Default> Decoder for ProstDecoder<T> {
    type Item = T;
    type Error = Status;
    fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<T>, Status> {
        T::decode(src).map(Some).map_err(|e| Status::internal(format!("cannot decode: {e}")))
    }
}

pub struct ProstCodec<E, D>(PhantomData<fn(E) -> D>);
impl<E, D> Default for ProstCodec<E, D> { fn default() -> Self { Self(PhantomData) } }
impl<E: prost::Message + 'static, D: prost::Message + Default + 'static> Codec for ProstCodec<E, D> {
    type Encode = E;
    type Decode = D;
    type Encoder = ProstEncoder<E>;
    type Decoder = ProstDecoder<D>;
    fn encoder(&mut self) -> Self::Encoder { ProstEncoder(PhantomData) }
    fn decoder(&mut self) -> Self::Decoder { ProstDecoder(PhantomData) }
}
