// SPDX-License-Identifier: MPL-2.0
//! Optimize the private staging copy of the declared browser assets.
use crate::{assets, release};
use anyhow::{Context, Result, ensure};
use flate2::{
    Compression, Decompress, FlushDecompress, Status,
    write::{GzEncoder, ZlibEncoder},
};
use html5gum::{DefaultEmitter, Token, Tokenizer};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

pub(super) fn sha256(bytes: &[u8]) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes);
    data_encoding::HEXLOWER.encode(digest.as_ref())
}

// Only rewrite a contiguous IDAT stream. Leave animated, damaged, oversized
// and non-beneficial images intact, including all metadata and color profiles.
fn png(data: &[u8]) -> Option<Vec<u8>> {
    const MAX_ROWS: u64 = 32 << 20;
    data.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut i = 8;
    let mut first = None;
    let mut end = 0;
    let mut compressed = Vec::new();
    loop {
        let len = u32::from_be_bytes(data.get(i..i + 4)?.try_into().ok()?) as usize;
        let next = i.checked_add(len)?.checked_add(12)?;
        let chunk = data.get(i..next)?;
        if crc32fast::hash(&chunk[4..len + 8]).to_be_bytes() != chunk[len + 8..] {
            return None;
        }
        match &chunk[4..8] {
            b"acTL" => return None,
            b"IHDR" if i == 8 && len == 13 => (),
            _ if i == 8 => return None,
            b"IDAT" => {
                if first.is_some() && i != end {
                    return None;
                }
                first.get_or_insert(i);
                compressed.extend_from_slice(&chunk[8..8 + len]);
                end = next;
            }
            b"IEND" if len == 0 && next == data.len() => break,
            b"IEND" | b"IHDR" => return None,
            _ => (),
        }
        i = next;
    }
    let start = first?;
    let mut decoder = Decompress::new(true);
    let mut out = ZlibEncoder::new(Vec::new(), Compression::best());
    let mut buf = [0; 8192];
    loop {
        let (read, written) = (decoder.total_in(), decoder.total_out());
        let status = decoder
            .decompress(
                &compressed[read as usize..],
                &mut buf,
                FlushDecompress::None,
            )
            .ok()?;
        let n = (decoder.total_out() - written) as usize;
        if decoder.total_out() > MAX_ROWS {
            return None;
        }
        out.write_all(&buf[..n]).ok()?;
        if status == Status::StreamEnd {
            break;
        }
        if n == 0 && decoder.total_in() == read {
            return None;
        }
    }
    if decoder.total_in() != compressed.len() as u64 {
        return None;
    }
    let bytes = out.finish().ok()?;
    if bytes.len() + 12 >= end - start {
        return None;
    }
    let mut result = data[..start].to_vec();
    result.extend((bytes.len() as u32).to_be_bytes());
    result.extend(b"IDAT");
    result.extend(bytes);
    result.extend(crc32fast::hash(&result[start + 4..]).to_be_bytes());
    result.extend(&data[end..]);
    Some(result)
}

// esbuild is optional. Feed only the approved bytes, in an empty working
// directory. Never resolve imports, project plugins, or a project config.
fn minify(tool: &Path, raw: &[u8], loader: &str) -> Option<Vec<u8>> {
    if raw.len() < 100 {
        return None;
    }
    let tmp = release::Stage::create(&env::temp_dir().join(sha256(raw))).ok()?;
    let input = tmp.path().join("in");
    let output = tmp.path().join("out");
    let err = tmp.path().join("err");
    fs::write(&input, raw).ok()?;
    let mut child = Command::new(tool)
        .current_dir(tmp.path())
        .args([
            &format!("--loader={loader}"),
            "--minify-whitespace",
            "--legal-comments=inline",
            "--charset=utf8",
        ])
        .stdin(fs::File::open(input).ok()?)
        .stdout(fs::File::create(&output).ok()?)
        .stderr(fs::File::create(&err).ok()?)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    if fs::metadata(err).ok()?.len() != 0 {
        return None;
    }
    let data = crate::project::read_bounded(&output, raw.len() - 1).ok()?;
    (!data.is_empty()).then_some(data)
}

fn has_integrity(html: &str) -> bool {
    html.to_ascii_lowercase()
        .match_indices("integrity")
        .any(|(i, _)| {
            let before = html.as_bytes().get(i.wrapping_sub(1));
            !before.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                && html[i + 9..].trim_start().starts_with('=')
        })
}

fn page(html: &str, web: &Path, types: &Value, tool: Option<&Path>) -> Result<Vec<u8>> {
    let mut emitter = DefaultEmitter::<usize>::new_with_span();
    emitter.naively_switch_states(true);
    let mut result = String::new();
    let mut cursor = 0;
    let mut inline = None;
    // Edit original byte ranges to preserve comments, entities and formatting.
    let mut edit = |start: usize, end: usize, new: &str| -> Result<()> {
        result.push_str(
            html.get(cursor..start)
                .context("Invalid HTML source range")?,
        );
        result.push_str(new);
        cursor = end;
        Ok(())
    };
    for token in Tokenizer::new_with_emitter(html, emitter) {
        match token? {
            Token::StartTag(tag) => {
                let (start, end) = (tag.span.start, tag.span.end);
                let attrs = &tag.attributes;
                match tag.name.0.as_slice() {
                    b"script" | b"style" if attrs.is_empty() && tool.is_some() => {
                        inline = Some((end, tag.name));
                    }
                    b"img"
                        if !attrs.contains_key(&b"loading"[..])
                            && !attrs.contains_key(&b"fetchpriority"[..]) =>
                    {
                        let hints = if attrs.contains_key(&b"decoding"[..]) {
                            " loading=\"lazy\""
                        } else {
                            " loading=\"lazy\" decoding=\"async\""
                        };
                        edit(start + 4, start + 4, hints)?;
                    }
                    b"link"
                        if attrs.len() == 2
                            && attrs
                                .get(&b"rel"[..])
                                .is_some_and(|x| x.value.0 == b"stylesheet") =>
                    {
                        let Some(attr) = attrs.get(&b"href"[..]) else {
                            continue;
                        };
                        let href = std::str::from_utf8(&attr.value.0)?;
                        let path = href
                            .strip_prefix("./")
                            .or_else(|| href.strip_prefix('/'))
                            .unwrap_or(href);
                        if !path.ends_with(".css") || types.get(path).is_none() {
                            continue;
                        }
                        let file = web.join(path);
                        if fs::metadata(&file)?.len() > 4096 {
                            continue;
                        }
                        let css = fs::read_to_string(file)?;
                        let lower = css.to_ascii_lowercase();
                        if !["url", "@", "\\", "</style", "image-set"]
                            .iter()
                            .any(|s| lower.contains(s))
                        {
                            edit(start, end, &format!("<style>{css}</style>"))?;
                        }
                    }
                    _ => (),
                }
            }
            Token::EndTag(tag) => {
                if let (Some((start, name)), Some(tool)) = (inline.take(), tool)
                    && tag.name == name
                {
                    let end = tag.span.start;
                    let raw = html
                        .get(start..end)
                        .context("Invalid inline source range")?;
                    let loader = if name.0 == b"script" { "js" } else { "css" };
                    if let Some(new) = minify(tool, raw.as_bytes(), loader) {
                        let s = std::str::from_utf8(&new)?;
                        let lower = s.to_ascii_lowercase();
                        if !lower.contains("</script") && !lower.contains("</style") {
                            edit(start, end, s)?
                        }
                    }
                }
            }
            _ => (),
        }
    }
    result.push_str(html.get(cursor..).context("Invalid HTML source range")?);
    Ok(result.into_bytes())
}

fn bind(data: &[u8], host: &str) -> Result<Option<Vec<u8>>> {
    const SLOT: &str = "const robioRoomHost = location.host // robio:room-host-v1";
    let Ok(text) = std::str::from_utf8(data) else {
        return Ok(None);
    };
    if !text.contains("// robio:drop-in-v1") {
        return Ok(None);
    }
    if text.contains(SLOT) {
        return Ok(Some(
            text.replace(SLOT, &format!("const robioRoomHost = {}", json!(host)))
                .into_bytes(),
        ));
    }
    let mut old = text.to_owned();
    for expr in [
        "(hosted ? \"wss://\" : \"ws://\")+location.host",
        "\"wss://\"+location.host",
    ] {
        ensure!(
            old.contains(expr),
            "Unknown generated transport. Regenerate with robio transport."
        );
        old = old.replacen(expr, &json!(format!("wss://{host}")).to_string(), 1);
    }
    Ok(Some(old.into_bytes()))
}

pub(super) fn run(web: &Path, host: &str, auto: bool, types: &Value) -> Result<Value> {
    let integrity = has_integrity(&fs::read_to_string(web.join("index.html"))?);
    let auto = auto && !integrity;
    let tool = auto.then(|| env::var_os("PATH")).flatten().and_then(|p| {
        env::split_paths(&p)
            .filter(|d| d.is_absolute())
            .map(|d| d.join("esbuild"))
            .find(|p| p.is_file())
    });
    let mut entries = json!({});
    let mut blobs = BTreeMap::new();
    let (mut input, mut output, mut transfer, mut optimized) = (0, 0, 0, 0);
    let files = types.as_object().context("Missing asset types")?;
    for name in files
        .keys()
        .map(String::as_str)
        .filter(|n| *n != "index.html")
        .chain(["index.html"])
    {
        let file = web.join(name);
        let original = fs::read(&file)?;
        let ext = name.rsplit_once('.').context("Missing extension")?.1;
        let mut data = original.clone();
        if matches!(ext, "html" | "js" | "mjs")
            && let Some(bound) = bind(&data, host)?
        {
            ensure!(
                ext == "html" || !integrity,
                "Bind the external transport before computing subresource integrity."
            );
            data = bound;
        }
        if auto {
            match ext {
                "html" => data = page(std::str::from_utf8(&data)?, web, types, tool.as_deref())?,
                "png" => {
                    if let Some(smaller) = png(&data) {
                        data = smaller
                    }
                }
                "js" | "mjs" | "css" => {
                    if let Some(tool) = &tool
                        && let Some(smaller) =
                            minify(tool, &data, if ext == "css" { "css" } else { "js" })
                    {
                        data = smaller
                    }
                }
                _ => (),
            }
        }
        let n = data.len();
        if ext == "html" {
            ensure!(n <= assets::HTML_LIMIT, "Optimized HTML exceeds 2 MiB")
        } else {
            ensure!(n <= assets::FILE_LIMIT, "Optimized file exceeds its limit.");
            ensure!(
                output + n <= assets::TOTAL_LIMIT,
                "Optimized assets exceed 32 MiB."
            );
        }
        if data != original {
            fs::write(file, &data)?
        }
        let sha = sha256(&data);
        entries[name] = json!({"bytes":n,"sha256":sha,"type":types[name]});
        blobs.insert((sha, ext), n);
        input += original.len();
        output += n;
        optimized += usize::from(n < original.len());
        transfer += if (1000..=10_000_000).contains(&n)
            && matches!(ext, "html" | "js" | "mjs" | "json" | "css" | "wasm")
        {
            let mut gzip = GzEncoder::new(Vec::new(), Compression::best());
            gzip.write_all(&data)?;
            n.min(gzip.finish()?.len())
        } else {
            n
        };
    }
    let mut stats = json!({"inputBytes":input,"outputBytes":output,"transferEstimateBytes":transfer,
        "minifier":tool.map(|_|"esbuild"),"optimized":optimized});
    if integrity {
        stats["preservedIntegrity"] = json!(true)
    }
    Ok(
        json!({"stats":stats,"assets":entries,"usage":{"storedBytes":blobs.values().sum::<usize>(),"objects":blobs.len()}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_edit_real_images_without_an_explicit_priority() -> Result<()> {
        let prefix = "🎮 &amp;\r\n<!-- <img> --><script>let s='<img>'</script><textarea><img></textarea><img loading=eager><img fetchpriority=high>";
        let html = format!("{prefix}<IMG decoding=sync>");
        let edited = page(&html, Path::new("."), &json!({}), None)?;
        assert_eq!(
            String::from_utf8(edited)?,
            format!("{prefix}<IMG loading=\"lazy\" decoding=sync>")
        );
        Ok(())
    }

    #[test]
    fn integrity_and_generated_transport() -> Result<()> {
        assert!(has_integrity("<script INTEGRITY = 'hash'>"));
        assert!(!has_integrity("<img alt='integrity'>"));
        let legacy = br#"// robio:drop-in-v1
(hosted ? "wss://" : "ws://")+location.host
"wss://"+location.host"#;
        let bound = String::from_utf8(bind(legacy, "room.example:8443")?.unwrap())?;
        assert_eq!(bound.matches("wss://room.example:8443").count(), 2);
        assert!(bind(b"// robio:drop-in-v1\nunknown", "room.example").is_err());
        assert!(bind(b"location.host", "room.example")?.is_none());
        Ok(())
    }
}
