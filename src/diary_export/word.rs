use super::{body, heading, Row};
use std::fmt::Write;

fn paragraph(doc: &mut String, text: &str, size: u8, color: &str, keep: bool) {
    let follow = if keep { "<w:keepNext/>" } else { "" };
    let _ = write!(
        doc,
        r#"<w:p><w:pPr>{follow}<w:spacing w:after="140" w:line="335" w:lineRule="auto"/><w:wordWrap w:val="0"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="微软雅黑"/><w:color w:val="{color}"/><w:sz w:val="{size}"/></w:rPr><w:t xml:space="preserve">"#
    );
    for c in text.chars() {
        match c {
            '&' => doc.push_str("&amp;"),
            '<' => doc.push_str("&lt;"),
            '>' => doc.push_str("&gt;"),
            '\n' => doc.push_str(r#"</w:t><w:br/><w:t xml:space="preserve">"#),
            _ => doc.push(c),
        }
    }
    doc.push_str("</w:t></w:r></w:p>");
}

pub(super) fn build(subtitle: &str, rows: &[Row]) -> Result<Vec<u8>, String> {
    let mut doc = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
    );
    paragraph(&mut doc, "工作日记", 40, "173651", true);
    paragraph(&mut doc, subtitle, 21, "52667A", true);
    for row in rows {
        paragraph(&mut doc, &heading(row), 23, "006756", true);
        paragraph(&mut doc, &body(row), 22, "1D2C3B", false);
    }
    doc.push_str(r#"<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1200" w:bottom="1200" w:left="1200" w:right="1200" w:header="650" w:footer="650" w:gutter="0"/></w:sectPr></w:body></w:document>"#);
    const TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    const RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    store([
        ("[Content_Types].xml", TYPES),
        ("_rels/.rels", RELS),
        ("word/document.xml", &doc),
    ])
}

// Fixed, three-entry OPC archive (ZIP method 0). No paths or relationship targets from the diary.
fn store(parts: [(&str, &str); 3]) -> Result<Vec<u8>, String> {
    fn size(data: &[u8]) -> Result<u32, String> {
        data.len()
            .try_into()
            .map_err(|_| "Word 文件过大，请缩短日期范围".into())
    }
    let mut out = Vec::new();
    let mut index = Vec::new();
    for (name, part) in parts {
        let offset = size(&out)?;
        let data = part.as_bytes();
        let len = size(data)?;
        let mut crc = u32::MAX;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    0xedb88320 ^ (crc >> 1)
                } else {
                    crc >> 1
                }
            }
        }
        let mut fields = Vec::new();
        for x in [20u16, 0, 0, 0, 33] {
            fields.extend(x.to_le_bytes())
        }
        for x in [!crc, len, len] {
            fields.extend(x.to_le_bytes())
        }
        fields.extend((name.len() as u16).to_le_bytes());
        fields.extend([0; 2]);
        out.extend(b"PK\x03\x04");
        out.extend(&fields);
        out.extend(name.as_bytes());
        out.extend(data);
        index.extend(b"PK\x01\x02\x14\x00");
        index.extend(fields);
        index.extend([0; 10]);
        index.extend(offset.to_le_bytes());
        index.extend(name.as_bytes());
    }
    let start = size(&out)?;
    out.extend(&index);
    out.extend(b"PK\x05\x06\0\0\0\0\x03\0\x03\0");
    out.extend(size(&index)?.to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0; 2]);
    size(&out)?;
    Ok(out)
}
