//! Only attach decoded, normalized uploads to the last user turn after the
//! ordinary text payload has passed the provider's message checks.
use super::Provider;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
pub(crate) struct Picture {
    pub mime: String,
    pub data: String,
}
const INVALID: &str = "附件不是可发送的 PNG 或 JPEG 图片";
pub(super) fn attach(
    provider: Provider,
    payload: &mut Value,
    pictures: Vec<Picture>,
) -> Result<(), String> {
    if !(1..=4).contains(&pictures.len()) {
        return Err(INVALID.into());
    }
    let key = match provider {
        Provider::Gemini => "contents",
        Provider::Responses => "input",
        _ => "messages",
    };
    let message = payload[key]
        .as_array_mut()
        .and_then(|a| a.last_mut())
        .filter(|m| m["role"] == "user")
        .ok_or(INVALID)?;
    let mut parts = if provider == Provider::Gemini {
        message["parts"].take().as_array().ok_or(INVALID)?.clone()
    } else {
        let text = message["content"].take();
        if !text.is_string() {
            return Err(INVALID.into());
        }
        vec![json!({"type":if provider==Provider::Responses{"input_text"}else{"text"},"text":text})]
    };
    let mut total = 0;
    for Picture { mime, data } in pictures {
        if data.len() > 5_592_408 {
            return Err(INVALID.into());
        }
        let bytes = STANDARD.decode(&data).map_err(|_| INVALID)?;
        total += bytes.len();
        if total > 6 * 1024 * 1024
            || bytes.len() > 4 * 1024 * 1024
            || !(match mime.as_str() {
                "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
                _ => false,
            })
        {
            return Err(INVALID.into());
        }
        parts.push(match provider {
            Provider::OpenAi | Provider::Local => {
                json!({"type":"image_url","image_url":{"url":format!("data:{mime};base64,{data}")}})
            }
            Provider::Responses => {
                json!({"type":"input_image","image_url":format!("data:{mime};base64,{data}")})
            }
            Provider::Anthropic => {
                json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}})
            }
            Provider::Gemini => json!({"inlineData":{"mimeType":mime,"data":data}}),
        });
    }
    message[if provider == Provider::Gemini {
        "parts"
    } else {
        "content"
    }] = Value::Array(parts);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::Endpoint;
    fn picture() -> Picture {
        Picture {
            mime: "image/png".into(),
            data: STANDARD.encode(include_bytes!("../../../../companion/assets/cmspark.png")),
        }
    }
    #[test]
    fn only_inline_images_are_sent_in_the_expected_provider_format() {
        for provider in [
            Provider::Local,
            Provider::OpenAi,
            Provider::Responses,
            Provider::Anthropic,
            Provider::Gemini,
        ] {
            let endpoint = if provider == Provider::Local {
                Endpoint::local("http://127.0.0.1:8042/v1", "").unwrap()
            } else {
                Endpoint::confirm_remote(provider, provider.default_base(), "synthetic").unwrap()
            };
            let input = vec![json!({"role":"user","content":"检测图片"})];
            let mut payload = endpoint.payload("native", input, false).unwrap();
            let mut wrong = payload.clone();
            assert!(
                attach(
                    provider,
                    &mut wrong,
                    vec![Picture {
                        mime: "image/png".into(),
                        data: "https://no.test/image".into()
                    }]
                )
                .is_err()
            );
            attach(provider, &mut payload, vec![picture()]).unwrap();
            assert!(payload.to_string().contains("检测图片"));
            let section = match provider {
                Provider::Gemini => &payload["contents"][0]["parts"][1]["inlineData"]["data"],
                Provider::Responses => &payload["input"][0]["content"][1]["image_url"],
                Provider::Anthropic => &payload["messages"][0]["content"][1]["source"]["data"],
                _ => &payload["messages"][0]["content"][1]["image_url"]["url"],
            };
            assert!(section.as_str().unwrap().ends_with(&picture().data));
        }
    }
}
