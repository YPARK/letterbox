//! A listed message's preview and subject, as a server gives its start.

use crate::mail;

fn listed(raw: &str) -> mail::Summary {
    mail::summary(1, Default::default(), raw.len() as u32, raw.as_bytes())
}

#[test]
fn a_base64_part_cut_short_is_still_decoded() {
    let text = "[CAUTION: Non-UBC Email] Dear Professor, I am writing to ask about the seminar next week and whether there is room for one more speaker. ".repeat(20);
    let b64 = base64_lines(text.as_bytes());
    let raw = format!(
        "From: a@b.c\r\nSubject: Hi\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"XX\"\r\n\r\n--XX\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64}\r\n--XX--\r\n"
    );
    let header_end = raw.find("\r\n\r\n").unwrap() + 4;
    // As BODY.PEEK[TEXT]<0.2048> gives it: cut mid-line.
    let cut = &raw[..header_end + 2048 - 7];
    let s = listed(cut);
    assert!(s.preview.starts_with("[CAUTION"), "{}", s.preview);
}

#[test]
fn a_single_base64_body_cut_short_is_still_decoded() {
    let text = "[CAUTION: Non-UBC Email] Hello there, this is a long message. ".repeat(60);
    let b64 = base64_lines(text.as_bytes());
    let raw = format!(
        "From: a@b.c\r\nSubject: Hi\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64}\r\n"
    );
    let header_end = raw.find("\r\n\r\n").unwrap() + 4;
    let cut = &raw[..header_end + 2048 - 5];
    let s = listed(cut);
    assert!(s.preview.starts_with("[CAUTION"), "{}", s.preview);
}

#[test]
fn a_quoted_printable_part_cut_short_is_still_decoded() {
    let line = "It=92s the =E2=80=9Cbest=E2=80=9D plan we have,=20and more words follow here=\r\n to fill the line.\r\n";
    let raw = format!(
        "From: a@b.c\r\nSubject: Hi\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"XX\"\r\n\r\n--XX\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{}\r\n--XX--\r\n",
        line.repeat(40)
    );
    let header_end = raw.find("\r\n\r\n").unwrap() + 4;
    let cut = &raw[..header_end + 2048 - 3];
    let s = listed(cut);
    assert!(!s.preview.contains("=E2"), "{}", s.preview);
    assert!(!s.preview.contains("=20"), "{}", s.preview);
}

#[test]
fn a_subject_in_gbk_is_read() {
    // 答复 in GBK, as an encoded word.
    let raw = "From: a@b.c\r\nSubject: =?GB2312?B?tPC4tA==?=: Inquiry\r\n\r\nHello\r\n";
    let s = listed(raw);
    assert!(
        s.subject.starts_with("答复") && s.subject.ends_with(": Inquiry"),
        "{}",
        s.subject
    );
}

fn base64_lines(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out.as_bytes()
        .chunks(76)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join("\r\n")
}

#[test]
fn a_whole_message_with_no_line_end_at_its_end_keeps_its_last_line() {
    let raw = "From: a@b.c\r\nSubject: Hi\r\n\r\nHi Bob,\r\nCan we meet at 3?";
    assert_eq!(listed(raw).preview, "Hi Bob, Can we meet at 3?");
}
