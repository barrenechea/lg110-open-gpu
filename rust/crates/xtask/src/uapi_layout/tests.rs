use super::*;

const LIB_RS: &str = include_str!("../../../lg1xx-uapi/src/lib.rs");
const UAPI_MODULES: [(&str, &str); 3] = [
    ("consts", include_str!("../../../lg1xx-uapi/src/consts.rs")),
    ("ioctl", include_str!("../../../lg1xx-uapi/src/ioctl.rs")),
    ("types", include_str!("../../../lg1xx-uapi/src/types.rs")),
];

const SYNTHETIC_HEADER: &str = "
struct drm_gsgpu_new_type
{
    __u32 value;
};
struct plain_type { __u32 value; };
union drm_gsgpu_gem_create {
    struct drm_gsgpu_gem_create_in in;
    struct drm_gsgpu_gem_create_out out;
    __u64 new_union_member;
};
union drm_gsgpu_ctx_out {
    struct {
        __u32 ctx_id;
        __u32 _pad;
        __u32 new_anonymous_member;
    } alloc;
};
struct drm_gsgpu_info {
    __u64 return_pointer;
    union {
        struct { __u32 id; __u32 _pad; } mode_crtc;
        __u32 new_request_member[2];
    };
};
enum gsgpu_new_enum { GSGPU_NEW_CONSTANT = 1 << 2, GSGPU_OTHER_CONSTANT };
";

fn synthetic_header() -> CHeader {
    CHeader {
        types: scan(SYNTHETIC_HEADER).unwrap(),
        macros: HeaderMacros {
            object: BTreeSet::from([String::from("GSGPU_NEW_DEFINE")]),
            function: ["GSGPU_TILING_GET", "GSGPU_TILING_SET", "GSGPU_NEW_MACRO"]
                .map(String::from)
                .into(),
        },
    }
}

fn synthetic_problems(only_here: &[&str]) -> Vec<String> {
    let header = synthetic_header();
    let rust = RustMirror::new().unwrap();
    let mut problems = header_only_problems(&header, &rust, only_here);
    problems.extend(rust_only_problems(&header, &rust));
    problems
}

fn assert_reported(expected: &str) {
    let actual = synthetic_problems(&[]);

    assert!(
        actual.iter().any(|problem| problem == expected),
        "{expected:?} missing from {actual:#?}"
    );
}

#[test]
fn scanner_reports_a_struct_whose_brace_is_on_the_next_line() {
    assert_reported("struct drm_gsgpu_new_type has no Rust mirror");
}

#[test]
fn scanner_reports_a_struct_without_the_drm_gsgpu_prefix() {
    assert_reported("struct plain_type has no Rust mirror");
}

#[test]
fn scanner_reports_a_new_union_member() {
    assert_reported("union drm_gsgpu_gem_create member new_union_member has no Rust mirror");
}

#[test]
fn scanner_reports_a_new_member_of_an_anonymous_struct() {
    assert_reported(
        "__typeof__(((union drm_gsgpu_ctx_out *)0)->alloc) member new_anonymous_member has no Rust mirror",
    );
}

#[test]
fn scanner_reports_a_new_member_of_an_anonymous_union() {
    assert_reported("struct drm_gsgpu_info member new_request_member has no Rust mirror");
}

#[test]
fn scanner_reports_a_member_the_header_lost() {
    assert_reported("Rust lists struct drm_gsgpu_info member return_size, which the header lacks");
}

#[test]
fn scanner_reports_enum_constants() {
    assert_reported("GSGPU_NEW_CONSTANT has no Rust constant");
    assert_reported("GSGPU_OTHER_CONSTANT has no Rust constant");
}

#[test]
fn scanner_reports_a_new_define() {
    assert_reported("GSGPU_NEW_DEFINE has no Rust constant");
}

#[test]
fn scanner_reports_a_new_function_like_macro() {
    assert_reported("function-like macro GSGPU_NEW_MACRO is not on the allowlist");
}

#[test]
fn header_only_allowlist_hides_its_entries() {
    let only_here = [
        "GSGPU_NEW_DEFINE",
        "GSGPU_NEW_MACRO",
        "struct plain_type",
        "union drm_gsgpu_gem_create.new_union_member",
    ];

    let hidden = [
        "GSGPU_NEW_DEFINE has no Rust constant",
        "function-like macro GSGPU_NEW_MACRO is not on the allowlist",
        "struct plain_type has no Rust mirror",
        "union drm_gsgpu_gem_create member new_union_member has no Rust mirror",
    ];

    let actual = synthetic_problems(&only_here);

    for problem in hidden {
        assert!(!actual.iter().any(|actual| actual == problem), "{problem}");
    }
    assert!(
        !actual
            .iter()
            .any(|actual| actual.contains("is allowlisted")),
        "{actual:#?}"
    );
}

fn libdrm_header_with_enum_constant(name: &str) -> CHeader {
    CHeader {
        types: scan(&format!("enum {{ {name} = 999 }};")).unwrap(),
        macros: HeaderMacros::default(),
    }
}

#[test]
fn libdrm_allowlist_reports_a_lacked_name_defined_as_enum_constant() {
    let name = LIBDRM_LACKS[0];
    let expected = vec![format!(
        "{name} is on LIBDRM_LACKS, but the copy defines it"
    )];

    let actual = libdrm_allowlist_problems(&libdrm_header_with_enum_constant(name));

    assert_eq!(actual, expected);
}

#[test]
fn libdrm_allowlist_reports_a_lacked_name_defined_as_macro() {
    let name = LIBDRM_LACKS[0];
    let header = CHeader {
        types: scan("").unwrap(),
        macros: HeaderMacros {
            object: BTreeSet::from([String::from(name)]),
            ..HeaderMacros::default()
        },
    };
    let expected = vec![format!(
        "{name} is on LIBDRM_LACKS, but the copy defines it"
    )];

    let actual = libdrm_allowlist_problems(&header);

    assert_eq!(actual, expected);
}

#[test]
fn libdrm_allowlist_reports_a_differing_name_defined_as_enum_constant() {
    let (name, _) = LIBDRM_DIFFERS[0];
    let expected = vec![format!(
        "{name} is on LIBDRM_DIFFERS, but the copy defines it as an enum constant"
    )];

    let actual = libdrm_allowlist_problems(&libdrm_header_with_enum_constant(name));

    assert_eq!(actual, expected);
}

#[test]
fn header_only_allowlist_reports_a_stale_entry() {
    let actual = synthetic_problems(&["GSGPU_GONE"]);

    assert!(
        actual.contains(&String::from(
            "GSGPU_GONE is allowlisted, but it is not only in this header"
        )),
        "{actual:#?}"
    );
}

#[test]
fn macro_parser_splits_object_and_function_like_macros() {
    let defines = "#define GSGPU_X 1\n#define GSGPU_F(a,b) ((a) | (b))\n#define __GSGPU_DRM_H__\n";

    let actual = HeaderMacros::parse(defines);

    assert_eq!(actual.object, BTreeSet::from([String::from("GSGPU_X")]));
    assert_eq!(actual.function, BTreeSet::from([String::from("GSGPU_F")]));
}

#[test]
fn main_file_text_drops_included_and_builtin_lines() {
    let preprocessed = "# 1 \"/a b/gsgpu_drm.h\"\n# 1 \"<built-in>\" 1\nint builtin;\n\
        # 1 \"/a b/gsgpu_drm.h\"\n# 1 \"/inc/drm.h\" 1\nstruct drm_version { int x; };\n\
        # 5 \"/a b/gsgpu_drm.h\" 2\nstruct drm_gsgpu_x { int y; };\n";

    let drm_files = included_files("# 1 \"/inc/drm.h\"\n# 1 \"<built-in>\" 1\n");

    let actual = main_file_text(preprocessed, &drm_files).unwrap();

    assert_eq!(actual, "struct drm_gsgpu_x { int y; };\n");
}

#[test]
fn main_file_text_rejects_an_include_outside_the_drm_h_chain() {
    let preprocessed =
        "# 1 \"/a/gsgpu_drm.h\"\n# 1 \"/a/extra.h\" 1\nstruct drm_gsgpu_hidden { int a; };\n";
    let drm_files = included_files("# 1 \"/inc/drm.h\"\n");

    let actual = main_file_text(preprocessed, &drm_files);

    assert_eq!(
        actual,
        Err(String::from(
            "/a/gsgpu_drm.h includes /a/extra.h, which drm.h does not"
        ))
    );
}

#[test]
fn libdrm_facts_check_differs_and_skip_lacks() {
    let lacks = Fact {
        constant: Some(LIBDRM_LACKS[0]),
        assertion: String::from("1"),
    };
    let (differs_name, differs_value) = LIBDRM_DIFFERS[0];
    let differs = Fact {
        constant: Some(differs_name),
        assertion: String::from("1"),
    };

    let actual_lacks = lacks.c_lines();
    let actual_differs = differs.c_lines();

    assert_eq!(
        actual_lacks,
        format!("#ifndef {LIBDRM_COPY}\n_Static_assert(1, \"1\");\n#else\n#endif\n")
    );
    assert!(actual_differs.contains(&format!("#ifndef {differs_name}\n#error")));
    assert!(actual_differs.contains(&format!(
        "#else\n_Static_assert({0}, \"{0}\");",
        constant_assertion(differs_name, differs_value)
    )));
}

#[test]
fn libdrm_allowlists_name_mirrored_constants() {
    let constants: BTreeSet<&str> = constants().unwrap().iter().map(|(name, _)| *name).collect();

    let differs = LIBDRM_DIFFERS.iter().map(|(name, _)| name);
    for name in LIBDRM_LACKS.iter().chain(differs) {
        assert!(
            constants.contains(name),
            "{name} is not a mirrored constant"
        );
    }
}

#[derive(Debug, Default)]
struct RustItems {
    consts: Vec<&'static str>,
    types: BTreeMap<&'static str, Vec<&'static str>>,
    without_repr_c: Vec<&'static str>,
}

fn rust_items() -> RustItems {
    let mut items = RustItems::default();
    for source in UAPI_MODULES
        .iter()
        .map(|(_, source)| *source)
        .chain([LIB_RS])
    {
        parse_rust_source(source, &mut items);
    }
    items
}

fn parse_rust_source(source: &'static str, items: &mut RustItems) {
    let mut depth = 0_usize;
    let mut current: Option<&str> = None;
    let mut is_repr_c = false;
    let mut previous = "";
    for line in source.lines().map(str::trim) {
        let item = line.strip_prefix("pub ").unwrap_or(line);
        assert!(
            !item.starts_with("mod ")
                || item.ends_with(';')
                || (previous == "#[cfg(test)]" && line == "mod tests {"),
            "inline module in the uAPI: {line}"
        );
        previous = line;
        if let Some(name) = current {
            if line == "}" {
                current = None;
            } else if !line.is_empty() {
                let field = line.strip_prefix("pub ").unwrap_or(line);
                let (field, _) = field
                    .split_once(':')
                    .filter(|_| line.ends_with(','))
                    .unwrap_or_else(|| panic!("unparsed line in {name}: {line}"));
                items.types.get_mut(name).unwrap().push(field);
            }
            continue;
        }
        assert!(
            depth == 0 || !line.starts_with("pub"),
            "pub item below file scope: {line}"
        );
        if depth == 0 {
            if line == "#[repr(C)]" {
                is_repr_c = true;
                continue;
            }
            if let Some(rest) = line.strip_prefix("pub const ") {
                items.consts.push(rest.split([':', ' ']).next().unwrap());
            }
            if let Some(name) = type_item(line) {
                if !is_repr_c {
                    items.without_repr_c.push(name);
                }
                items.types.insert(name, Vec::new());
                current = Some(name);
                is_repr_c = false;
                continue;
            }
            if !line.starts_with("#[") {
                is_repr_c = false;
            }
        }
        let opened = line.matches('{').count();
        let closed = line.matches('}').count();
        depth = (depth + opened).checked_sub(closed).unwrap();
    }
}

fn type_item(line: &'static str) -> Option<&'static str> {
    let rest = line
        .strip_prefix("pub(crate) ")
        .or_else(|| line.strip_prefix("pub "))
        .unwrap_or(line);
    let keyword = ["struct ", "union ", "enum ", "type "]
        .into_iter()
        .find(|keyword| rest.starts_with(keyword))?;
    let name = line
        .strip_prefix("pub ")
        .and_then(|rest| rest.strip_prefix(keyword))
        .and_then(|rest| rest.strip_suffix(" {"))
        .filter(|name| name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric()))
        .filter(|_| keyword != "enum " && keyword != "type ");
    Some(name.unwrap_or_else(|| panic!("unparsed item: {line}")))
}

#[test]
fn lib_rs_declares_only_the_modules_the_tests_read() {
    let expected: Vec<&str> = UAPI_MODULES.iter().map(|(name, _)| *name).collect();

    let actual: Vec<&str> = LIB_RS
        .lines()
        .filter_map(|line| line.trim().strip_prefix("mod "))
        .chain(
            LIB_RS
                .lines()
                .filter_map(|line| line.trim().strip_prefix("pub mod ")),
        )
        .map(|rest| rest.trim_end_matches(';'))
        .collect();

    assert_eq!(actual, expected);
}

#[test]
fn constants_list_matches_every_pub_const() {
    let mut expected: Vec<&str> = rust_items().consts;
    expected.sort_unstable();

    let mut actual: Vec<&str> = constants().unwrap().iter().map(|(name, _)| *name).collect();
    actual.sort_unstable();

    assert_eq!(actual, expected);
}

#[test]
fn every_uapi_type_is_repr_c() {
    let actual = rust_items().without_repr_c;

    assert!(actual.is_empty(), "{actual:?}");
}

#[test]
fn layout_lists_match_every_pub_struct_and_union_in_types_rs() {
    let expected = rust_items().types;

    let mut actual: BTreeMap<&str, Vec<&str>> = rust_lists()
        .iter()
        .map(|list| {
            let mut fields: Vec<&str> = list.fields.iter().map(|(field, _)| *field).collect();
            if list.kind == "partial" {
                fields.push("request");
            }
            (list.rust, fields)
        })
        .collect();
    actual.insert("InfoRequest", INFO_REQUEST_MEMBERS.to_vec());

    assert_eq!(actual, expected);
}

#[test]
fn constant_assertion_keeps_values_above_long_long_max_unsigned() {
    let actual = constant_assertion("GSGPU_TOP_BIT", 1_i128 << 63);

    assert_eq!(
        actual,
        "(unsigned long long)(GSGPU_TOP_BIT) == 9223372036854775808ULL"
    );
}

#[test]
fn constant_assertion_keeps_negative_values_signed() {
    let actual = constant_assertion("GSGPU_CTX_PRIORITY_UNSET", -2048);

    assert_eq!(actual, "(long long)(GSGPU_CTX_PRIORITY_UNSET) == -2048LL");
}
