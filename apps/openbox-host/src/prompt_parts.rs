use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptPart {
    r#type: String,
    name: String,
    mime_type: String,
    data_base64: String,
    sha256: String,
    attachment_id: String,
    source_sha256: String,
    page_number: Option<u32>,
}

pub fn prepare(parts: &[PromptPart]) -> Result<(Vec<Value>, Value), String> {
    if parts.len() > 16 {
        return Err("OPENBOX_ATTACHMENT_INVALID".into());
    }
    let mut prompt = Vec::new();
    let mut metadata = Vec::new();
    let mut total = 0usize;
    for p in parts {
        let invalid = || "OPENBOX_ATTACHMENT_INVALID".to_owned();
        if p.data_base64.len() > 5_592_408
            || p.name.is_empty()
            || p.name.len() > 255
            || p.attachment_id.is_empty()
            || p.attachment_id.len() > 256
            || p.sha256.len() != 64
            || p.source_sha256.len() != 64
            || !p
                .source_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || p.page_number == Some(0)
        {
            return Err(invalid());
        }
        let bytes = STANDARD.decode(&p.data_base64).map_err(|_| invalid())?;
        total = total.checked_add(bytes.len()).ok_or_else(invalid)?;
        if bytes.len() > 4 * 1024 * 1024
            || total > 8 * 1024 * 1024
            || format!("{:x}", Sha256::digest(&bytes)) != p.sha256
            || (p.page_number.is_none() && p.source_sha256 != p.sha256)
        {
            return Err(invalid());
        }
        let content = match (p.r#type.as_str(), p.mime_type.as_str()) {
            ("text", "text/plain") if p.page_number.is_none() && !bytes.contains(&0) => {
                json!({"type":"text","text":std::str::from_utf8(&bytes).map_err(|_| invalid())?})
            }
            ("pdf", "application/pdf")
                if p.page_number.is_none() && bytes.starts_with(b"%PDF-") =>
            {
                json!({"type":"resource","resource":{"uri":format!("openbox://attachment/{}", p.sha256),"mimeType":p.mime_type,"blob":p.data_base64}})
            }
            ("image", "image/png") if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => {
                json!({"type":"image","mimeType":p.mime_type,"data":p.data_base64})
            }
            ("image", "image/jpeg")
                if bytes.starts_with(b"\xff\xd8\xff") && p.page_number.is_none() =>
            {
                json!({"type":"image","mimeType":p.mime_type,"data":p.data_base64})
            }
            _ => return Err(invalid()),
        };
        prompt.push(content);
        metadata.push(json!({"type":p.r#type,"name":p.name,"mime_type":p.mime_type,"sha256":p.sha256,"attachment_id":p.attachment_id,"source_sha256":p.source_sha256,"page_number":p.page_number,"size":bytes.len()}));
    }
    Ok((prompt, json!(metadata)))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn part() -> PromptPart {
        serde_json::from_value(json!({"type":"text","name":"a.txt","mime_type":"text/plain","data_base64":"aGVsbG8=","sha256":"2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824","attachment_id":"a","source_sha256":"2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824","page_number":null})).unwrap()
    }
    #[test]
    fn validates_bytes_and_keeps_metadata_without_contents() {
        let (prompt, metadata) = prepare(&[part()]).unwrap();
        assert_eq!(prompt[0]["text"], "hello");
        assert!(!metadata.to_string().contains("aGVsbG8="));
        let mut tampered = part();
        tampered.data_base64 = "d29ybGQ=".into();
        assert!(prepare(&[tampered]).is_err());
    }
    #[test]
    fn rejects_mislabeled_image_and_unknown_fields() {
        let mut image = part();
        image.r#type = "image".into();
        image.mime_type = "image/png".into();
        assert!(prepare(&[image]).is_err());
        assert!(serde_json::from_value::<PromptPart>(json!({"extra":true})).is_err());
    }
}
