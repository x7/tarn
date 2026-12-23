const EXTENSIONS: [&str; 6] = [
    "GL_OES_standard_derivatives",
    "GL_EXT_frag_depth",
    "GL_EXT_draw_buffers",
    "GL_EXT_shader_texture_lod",
    "GL_EXT_blend_func_extended",
    "GL_EXT_clip_cull_distance",
];

const LOOSE_GLOBALS: &str = "#extension GL_EXT_shader_non_constant_global_initializers : enable\n#line 1";

fn without_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find('/') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
            continue;
        }

        if !rest.starts_with("/*") {
            out.push('/');
            rest = &rest[1..];
            continue;
        }

        let end = rest[2..].find("*/").map_or(rest.len(), |end| end + 4);
        out.push(' ');
        out.extend(rest[..end].chars().filter(|ch| *ch == '\n'));
        rest = &rest[end..];
    }

    out.push_str(rest);

    out
}

fn extension_line(text: &str) -> String {
    let (name, behavior) = text.split_once(':').map_or((text.trim(), ""), |(name, behavior)| (name.trim(), behavior.trim()));
    if EXTENSIONS.contains(&name) && matches!(behavior, "enable" | "require" | "warn" | "disable") {
        return format!("#extension {name} : {behavior}");
    }

    match behavior {
        "require" => "#error this extension is not available".to_string(),
        _ => String::new(),
    }
}

fn directive(line: &str) -> Option<String> {
    let text = line.trim_start().strip_prefix('#')?.trim_start();
    let word: String = text.chars().take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_').collect();
    let rest = text[word.len()..].trim();
    match word.as_str() {
        "extension" => Some(extension_line(rest)),
        "version" if rest.split_whitespace().eq(["300", "es"]) => None,
        "version" if rest == "100" => None,
        "version" => Some("#error this shader version is not available".to_string()),
        "pragma" if !rest.starts_with("STDGL") => Some(String::new()),
        "include" | "line" => Some(String::new()),
        _ => None,
    }
}

pub fn clean(source: &str) -> String {
    let plain: String = source.chars().map(|ch| match ch.is_ascii() && ch != '\0' { true => ch, false => ' ' }).collect();
    let joined = plain.replace("\r\n", "\n").replace('\r', "\n").replace("\\\n", "");
    let lines = without_comments(&joined);
    let kept: Vec<String> = lines.split('\n').map(|line| directive(line).unwrap_or_else(|| line.to_string())).collect();

    with_loose_globals(kept.join("\n"))
}

fn with_loose_globals(source: String) -> String {
    let words = source.trim_start();
    if words.is_empty() || words.starts_with("#error") {
        return source;
    }

    let version = source.lines().position(|line| line.trim_start().trim_start_matches('#').trim_start().starts_with("version"));
    let Some(at) = version else {
        return format!("{LOOSE_GLOBALS}\n{source}");
    };

    let mut lines: Vec<&str> = source.split('\n').collect();
    if lines[at].contains("300") {
        return source;
    }

    lines.insert(at + 1, LOOSE_GLOBALS);

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_extensions_reach_the_driver() {
        assert_eq!(clean("#version 300 es\nvoid main(){}"), "#version 300 es\nvoid main(){}");
        assert!(clean("#extension GL_OES_standard_derivatives : enable\n").ends_with("\n#extension GL_OES_standard_derivatives : enable\n"));
        for hidden in ["#extension GL_NV_gpu_shader5 : enable", "# ext\\\nension GL_NV_gpu_shader5:enable", "/* a */ #/**/extension GL_NV_bindless_texture : enable", "#extension all : enable"] {
            let text = clean(hidden);
            assert!(!text.contains("NV") && !text.contains("all"), "{hidden} became {text}");
        }

        assert!(clean("#version 320 es\n").starts_with("#error"));
        assert!(clean("#extension GL_NV_gpu_shader5 : require").starts_with("#error"));
        assert_eq!(without_comments("float a = b / c; // x\nint d;"), "float a = b / c; \nint d;");
        assert_eq!(without_comments("a /* 1\n2 */ b"), "a  \n b");
    }
}
