use super::cli::{mod_src, walk_files};
use super::utils::{Error, Result};
use regex::Regex;

const RULES: &[(&str, &str)] = &[
    (r"(^|[^\w.])global\b", "替换为 Factorio 2.x 的 storage"),
    (
        r"\bgame\.(json_to_table|table_to_json|encode_string|decode_string)\b",
        "使用 helpers 的 JSON 或编码接口",
    ),
    (
        r"\bgame\.\w+_prototypes\b",
        "使用 Factorio 2.x 的 prototypes",
    ),
    (
        r"\bmath\.random\b",
        "使用同步的 game.create_random_generator",
    ),
    (r"\bgame\.player\b", "RCON 中没有 game.player"),
    (r"\bdirection\s*=\s*\d", "方向使用 defines.direction"),
    (
        r"\bdefines\.direction\.\w+\s*[+*/-]\s*\d",
        "直接使用 Factorio 2.x 的方向枚举",
    ),
];

fn long_bracket(source: &[u8], index: usize) -> Option<(usize, usize)> {
    if source.get(index) != Some(&b'[') {
        return None;
    }
    let count = source[index + 1..]
        .iter()
        .take_while(|&&byte| byte == b'=')
        .count();
    let end = index + count + 1;
    (source.get(end) == Some(&b'[')).then_some((end + 1, count))
}

fn strip_comments_and_strings(source: &str) -> String {
    let input = source.as_bytes();
    let mut result = input.to_vec();
    let mut index = 0;
    while index < input.len() {
        let start = index;
        let comment = input[index..].starts_with(b"--");
        let bracket_start = index + if comment { 2 } else { 0 };
        if let Some((body, equals)) = long_bracket(input, bracket_start) {
            index = body;
            while index < input.len() {
                let end = index + 1 + equals;
                if input[index] == b']'
                    && input.get(end) == Some(&b']')
                    && input[index + 1..end].iter().all(|&byte| byte == b'=')
                {
                    index = end + 1;
                    break;
                }
                index += 1;
            }
        } else if comment {
            index = input[index..]
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or(input.len(), |offset| index + offset);
        } else if matches!(input[index], b'\'' | b'"') {
            let quote = input[index];
            index += 1;
            while index < input.len() {
                let byte = input[index];
                index += 1;
                if byte == quote {
                    break;
                }
                if byte == b'\\' && index < input.len() {
                    index += 1;
                }
            }
        } else {
            index += 1;
            continue;
        }
        for byte in &mut result[start..index] {
            if !matches!(*byte, b'\n' | b'\r') {
                *byte = b' ';
            }
        }
    }
    String::from_utf8(result).expect("Lua 源文件编码有效")
}

pub(super) fn check() -> Result<i32> {
    let root = mod_src();
    let mut files = Vec::new();
    walk_files(&root, &mut files);
    files.retain(|path| path.extension().is_some_and(|extension| extension == "lua"));
    files.sort_unstable();
    if files.is_empty() {
        return Err(Error::Value("Mod 目录缺少 Lua 源文件".into()));
    }
    let rules: Vec<_> = RULES
        .iter()
        .map(|(pattern, note)| (Regex::new(pattern).expect("有效的 Lua 检查规则"), *note))
        .collect();
    let mut problems = 0;
    for path in &files {
        let name = path.strip_prefix(&root).unwrap_or(path);
        let source = strip_comments_and_strings(&std::fs::read_to_string(path)?);
        for (line, text) in source.lines().enumerate() {
            for (pattern, note) in &rules {
                if pattern.is_match(text) {
                    eprintln!("{}:{} {note}", name.display(), line + 1);
                    problems += 1;
                }
            }
        }
    }
    println!("检查了 {} 个 Lua 文件，共 {problems} 处问题", files.len());
    Ok(i32::from(problems != 0))
}
