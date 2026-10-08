use super::*;
use bytes::Bytes;
use futures::StreamExt;

fn split_unicode() -> impl futures::Stream<Item = Result<Bytes, std::io::Error>> {
    let wire = "data: {\"choices\":[{\"delta\":{\"content\":\"hello 🙂\"},\"finish_reason\":null}]}\r\n\r\ndata: [DONE]\r\n\r\n";
    // Split inside a four-byte codepoint, as arbitrary HTTP chunks can do.
    let at = wire.find('🙂').unwrap() + 2;
    futures::stream::iter(vec![
        Ok(Bytes::copy_from_slice(&wire.as_bytes()[..at])),
        Ok(Bytes::copy_from_slice(&wire.as_bytes()[at..])),
    ])
}

#[tokio::test]
async fn translated_streams_preserve_split_utf8() {
    let messages = translate::stream_openai_to_anthropic(split_unicode(), "model".into())
        .collect::<Vec<_>>()
        .await
        .concat();
    assert!(String::from_utf8(messages).unwrap().contains("hello 🙂"));
    let responses = responses::stream_chat_to_responses(
        split_unicode(),
        "model".into(),
        responses::ChatContext::default(),
    )
    .collect::<Vec<_>>()
    .await
    .concat();
    assert!(String::from_utf8(responses).unwrap().contains("hello 🙂"));
}
