//! Closed, versioned syntax projection. Nothing evaluates shell text.
use std::{collections::BTreeSet, time::Instant};
use tree_sitter::{Node, ParseOptions, Parser};

pub(super) struct Shape {
    pub outcome: &'static str,
    pub steps: &'static str,
    pub sequence: &'static str,
    pub candidate: &'static str,
    pub features: BTreeSet<&'static str>,
    pub families: Vec<&'static str>,
}

impl Shape {
    pub fn unavailable(outcome: &'static str) -> Self {
        Self {
            outcome,
            steps: "unknown",
            sequence: "unknown",
            candidate: "unclassified",
            features: BTreeSet::new(),
            families: Vec::new(),
        }
    }
}

pub(super) fn parser() -> Parser {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .expect("compatible pinned shell grammar");
    parser
}

fn literal<'a>(node: Node<'_>, input: &'a [u8]) -> Option<&'a [u8]> {
    let raw = &input[node.byte_range()];
    match node.kind() {
        "word" | "number"
            if raw
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"_./,:=@+%-".contains(b)) =>
        {
            Some(raw)
        }
        "raw_string" if raw.len() >= 2 && !raw.contains(&b'\n') => Some(&raw[1..raw.len() - 1]),
        "string" if raw.len() >= 2 && !raw.iter().any(|b| b"$`\\\n".contains(b)) => {
            Some(&raw[1..raw.len() - 1])
        }
        _ => None,
    }
}

fn command<'a>(node: Node<'_>, input: &'a [u8]) -> Option<&'a [u8]> {
    let name = node.child_by_field_name("name")?;
    (node.kind() == "command" && name.named_child_count() == 1)
        .then(|| name.named_child(0))
        .flatten()
        .and_then(|child| literal(child, input))
}

fn family(node: Node<'_>, input: &[u8]) -> (&'static str, bool) {
    match command(node, input).and_then(|name| name.rsplit(|b| *b == b'/').next()) {
        Some(b"cat") => ("cat", true),
        Some(b"git") => ("git", true),
        Some(b"gh") => ("gh", true),
        Some(b"grep" | b"rg") => ("search", true),
        Some(b"sed" | b"head" | b"tail") => ("slice", true),
        Some(b"id" | b"whoami" | b"hostname" | b"uname") => ("identity", true),
        Some(b"ls" | b"stat" | b"df" | b"du") => ("inspect", true),
        Some(b"systemctl") => ("systemctl", true),
        Some(b"python" | b"python3") => ("python", false),
        Some(b"sqlite3") => ("sqlite", false),
        Some(b"ssh") => ("ssh", false),
        Some(b"echo" | b"printf") => ("diagnostic", false),
        _ => ("other", false),
    }
}

fn feature(kind: &str) -> Option<&'static str> {
    match kind {
        "if_statement" | "case_statement" => Some("branch"),
        "for_statement" | "c_style_for_statement" | "while_statement" | "until_statement" => {
            Some("loop")
        }
        "function_definition" | "subshell" | "compound_statement" => Some("block"),
        "command_substitution" | "process_substitution" => Some("substitution"),
        "simple_expansion" | "expansion" | "arithmetic_expansion" => Some("expansion"),
        "file_redirect" | "herestring_redirect" => Some("redirection"),
        "heredoc_redirect" => Some("heredoc"),
        "test_command" | "negated_command" => Some("guard"),
        "pipeline" => Some("pipeline"),
        "&" => Some("background"),
        _ => None,
    }
}

fn scan(root: Node<'_>) -> Option<BTreeSet<&'static str>> {
    let mut flags = BTreeSet::new();
    let mut pending = vec![(root, 0)];
    let mut visited = 0;
    while let Some((node, depth)) = pending.pop() {
        visited += 1;
        if visited > 40_000 || depth > 96 {
            return None;
        }
        flags.extend(feature(node.kind()));
        pending.extend(
            node.children(&mut node.walk())
                .map(|child| (child, depth + 1)),
        );
    }
    Some(flags)
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Link {
    And,
    Or,
    List,
    Background,
    Implicit,
}

fn flatten<'a>(
    node: Node<'a>,
    input: &[u8],
    units: &mut Vec<Node<'a>>,
    links: &mut Vec<Link>,
    mut link: Link,
) {
    if !matches!(node.kind(), "program" | "list") {
        if let Some(previous) = units.last() {
            if link == Link::Implicit
                && input[previous.end_byte()..node.start_byte()].contains(&b'\n')
            {
                link = Link::List;
            }
            links.push(link);
        }
        units.push(node);
        return;
    }
    for child in node.children(&mut node.walk()) {
        link = match child.kind() {
            "comment" => continue,
            "&&" => Link::And,
            "||" => Link::Or,
            ";" => Link::List,
            "&" => Link::Background,
            _ if child.is_named() => {
                flatten(child, input, units, links, link);
                Link::Implicit
            }
            _ => link,
        };
    }
}

fn setup(node: Node<'_>, input: &[u8], link: Option<Link>) -> Option<(&'static str, bool)> {
    match (node.kind(), command(node, input)) {
        (_, Some(b"cd")) => {
            let mut walker = node.walk();
            let mut args = node.children_by_field_name("argument", &mut walker);
            let exact = args
                .next()
                .and_then(|arg| literal(arg, input))
                .is_some_and(|path| {
                    path.starts_with(b"/")
                        && !path.starts_with(b"//")
                        && !path.iter().any(|b| b"\\\r".contains(b))
                })
                && args.next().is_none()
                && node.named_child_count() == 2
                && link == Some(Link::And);
            Some(("cwd_prefix", exact))
        }
        (_, Some(b"set")) => Some(("set_prefix", false)),
        (_, Some(b"export")) => Some(("env_prefix", false)),
        ("variable_assignment" | "variable_assignments", _) => {
            let category = if input[node.byte_range()].starts_with(b"PWD=") {
                "pwd_prefix"
            } else {
                "assignment_prefix"
            };
            Some((category, false))
        }
        ("declaration_command", _) if node.child(0).is_some_and(|c| c.kind() == "export") => {
            Some(("env_prefix", false))
        }
        _ => None,
    }
}

fn argv(node: Node<'_>, input: &[u8]) -> bool {
    if !family(node, input).1 {
        return false;
    }
    let mut walk = node.walk();
    let mut args = node.children_by_field_name("argument", &mut walk);
    node.named_child_count()
        == args
            .by_ref()
            .filter(|arg| literal(*arg, input).is_some())
            .count()
            + 1
}

pub(super) fn analyze(parser: &mut Parser, input: &[u8], expires: Instant) -> Shape {
    if input.contains(&0) || std::str::from_utf8(input).is_err() {
        return Shape::unavailable("invalid_encoding");
    }
    let mut read = |byte, _| input.get(byte..).unwrap_or_default();
    let mut abort = |_: &tree_sitter::ParseState| Instant::now() >= expires;
    let options = ParseOptions::new().progress_callback(&mut abort);
    let Some(tree) = parser.parse_with_options(&mut read, None, Some(options)) else {
        return Shape::unavailable("parser_error");
    };
    let root = tree.root_node();
    if root.has_error() {
        return Shape::unavailable("parser_error");
    }
    let Some(mut features) = scan(root) else {
        return Shape::unavailable("ast_limit");
    };
    let (mut units, mut links) = (Vec::new(), Vec::new());
    flatten(root, input, &mut units, &mut links, Link::Implicit);

    let only_and = links.iter().all(|link| *link == Link::And);
    let mut proven_cwd = 0;
    let mut setup_unknown = false;
    for (index, &unit) in units.iter().enumerate() {
        let link = links.get(index).copied();
        let Some((category, equivalent)) = setup(unit, input, link) else {
            break;
        };
        features.insert(category);
        if equivalent && index == 0 && only_and {
            proven_cwd = 1;
        } else {
            setup_unknown = true;
        }
    }
    if setup_unknown {
        features.insert("setup_review");
        proven_cwd = 0;
    }
    let units = &units[proven_cwd..];
    let links = &links[proven_cwd.min(links.len())..];
    for &unit in units {
        match command(unit, input) {
            Some(b"test" | b"[" | b"true" | b"false" | b"/usr/bin/test") => {
                features.insert("guard");
            }
            Some(b"sudo" | b"doas" | b"su") => {
                features.insert("privilege_wrapper");
            }
            Some(
                b"cd" | b"set" | b"eval" | b"exec" | b"read" | b"trap" | b"export" | b"unset"
                | b"." | b"source" | b"sh" | b"bash",
            ) => {
                features.insert("shell_state");
            }
            _ => {}
        }
        if matches!(
            unit.kind(),
            "variable_assignment" | "variable_assignments" | "declaration_command"
        ) {
            features.insert("shell_state");
        }
    }
    let opaque = [
        "branch",
        "loop",
        "block",
        "substitution",
        "background",
        "heredoc",
    ]
    .into_iter()
    .any(|flag| features.contains(flag));
    let sequence = match units.len() {
        _ if setup_unknown => "setup_unknown",
        _ if opaque => "opaque",
        0 => "no_operation",
        1 => "single",
        _ if links.iter().all(|link| *link == Link::And) => "and_chain",
        _ if links.iter().all(|link| *link == Link::List) => "continuation_list",
        _ if links.iter().all(|link| *link == Link::Or) => "fallback",
        _ if links.contains(&Link::Or) => "mixed_conditional",
        _ => "mixed",
    };
    let steps = if opaque || setup_unknown {
        "unknown"
    } else {
        match units.len() {
            0 => "0",
            1 => "1",
            2 => "2",
            3 => "3",
            4..=8 => "4-8",
            _ => "9+",
        }
    };
    let semantic = features.iter().any(|f| {
        !matches!(
            *f,
            "cwd_prefix" | "env_prefix" | "pwd_prefix" | "assignment_prefix" | "set_prefix"
        )
    });
    let candidate = match sequence {
        "opaque" | "setup_unknown" => "complex_or_unknown",
        "single" | "no_operation" if !semantic => "no_array_needed",
        "and_chain" if !semantic && units.len() <= 8 && units.iter().all(|n| argv(*n, input)) => {
            "stop_candidate"
        }
        _ => "shell_or_manual_review",
    };
    let families = if !opaque && !setup_unknown && (2..=8).contains(&units.len()) {
        units.iter().map(|u| family(*u, input).0).collect()
    } else {
        Vec::new()
    };
    for (link, name) in [
        (Link::And, "link_and"),
        (Link::Or, "link_or"),
        (Link::List, "link_sequence"),
    ] {
        if links.contains(&link) {
            features.insert(name);
        }
    }
    Shape {
        outcome: "parsed",
        steps,
        sequence,
        candidate,
        features,
        families,
    }
}
