//! Bounded reads for non-streaming replies from the hub and local services.
//! Check actual chunks too, since a length header need not be present.

#[derive(Debug)]
pub enum ReadError {
    TooLarge,
    Transport(reqwest::Error),
}

fn append(body: &mut Vec<u8>, chunk: &[u8], limit: usize) -> Result<(), ReadError> {
    if chunk.len() > limit.saturating_sub(body.len()) {
        return Err(ReadError::TooLarge);
    }
    body.extend_from_slice(chunk);
    Ok(())
}

pub async fn read(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, ReadError> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(ReadError::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(ReadError::Transport)? {
        append(&mut body, &chunk, limit)?;
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_cannot_exceed_the_budget() {
        let mut bytes = Vec::new();
        append(&mut bytes, b"ab", 4).unwrap();
        append(&mut bytes, b"cd", 4).unwrap();
        assert!(matches!(
            append(&mut bytes, b"e", 4),
            Err(ReadError::TooLarge)
        ));
        assert_eq!(bytes, b"abcd");
    }

    #[tokio::test]
    async fn declared_and_streamed_bodies_obey_the_same_limit() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"test".to_vec()))
            .mount(&server)
            .await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let reply = async || client.get(server.uri()).send().await.unwrap();
        assert!(matches!(
            read(reply().await, 3).await,
            Err(ReadError::TooLarge)
        ));
        assert_eq!(read(reply().await, 4).await.unwrap(), b"test");
    }
}
