use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fs;
use std::io::{self, Write as _};
use std::mem::{align_of, offset_of, size_of};
use std::path::Path;
use std::process::Command;

use lg1xx_uapi as uapi;

use crate::header_scan::{
    ScannedHeader, anonymous_member_type as anonymous, included_files, main_file_text, scan,
};
use crate::{Paths, capture_stdout, run_command};

const KERNEL_HEADER: &str = "src/kernel/tree-stride2/kernel-staging/include/uapi/drm/gsgpu_drm.h";
const LIBDRM_HEADER: &str = "bridge/libdrm-gsgpu/include/drm/gsgpu_drm.h";
const HEADER_GUARD: &str = "__GSGPU_DRM_H__";
const HOST_CC: &str = "cc";
const C_STANDARD: &str = "-std=gnu11";
const LIBDRM_COPY: &str = "UAPI_LAYOUT_LIBDRM_COPY";

const FUNCTION_MACROS: &[&str] = &["GSGPU_TILING_GET", "GSGPU_TILING_SET"];

const LIBDRM_LACKS: &[&str] = &[
    "GSGPU_GEM_DOMAIN_MASK",
    "GSGPU_GEM_CREATE_MQD_GFX9",
    "GSGPU_GEM_CREATE_COMPRESSED_MASK",
    "GSGPU_CTX_OP_QUERY_STATE2",
    "GSGPU_CTX_QUERY2_FLAGS_RESET",
    "GSGPU_CTX_QUERY2_FLAGS_VRAMLOST",
    "GSGPU_CTX_QUERY2_FLAGS_GUILTY",
    "GSGPU_CHUNK_ID_BO_HANDLES",
    "GSGPU_IB_FLAG_TC_WB_NOT_INVALIDATE",
    "GSGPU_INFO_FW_XDMA",
    "GSGPU_INFO_FW_VCN",
    "GSGPU_INFO_FW_GFX_RLC_RESTORE_LIST_CNTL",
    "GSGPU_INFO_FW_GFX_RLC_RESTORE_LIST_GPM_MEM",
    "GSGPU_INFO_FW_GFX_RLC_RESTORE_LIST_SRM_MEM",
    "GSGPU_INFO_SENSOR_STABLE_PSTATE_GFX_SCLK",
    "GSGPU_INFO_SENSOR_STABLE_PSTATE_GFX_MCLK",
    "GSGPU_VRAM_TYPE_DDR4",
    "GSGPU_FAMILY_SI",
    "GSGPU_FAMILY_CI",
    "GSGPU_FAMILY_KV",
    "GSGPU_FAMILY_VI",
    "GSGPU_FAMILY_CZ",
    "GSGPU_FAMILY_AI",
    "GSGPU_FAMILY_RV",
];

const LIBDRM_DIFFERS: &[(&str, i128)] = &[("GSGPU_HW_IP_NUM", 8)];

const LIBDRM_ONLY: &[&str] = &[
    "GSGPU_HW_IP_COMPUTE",
    "GSGPU_HW_IP_UVD",
    "GSGPU_HW_IP_VCE",
    "GSGPU_HW_IP_UVD_ENC",
    "GSGPU_HW_IP_VCN_DEC",
    "GSGPU_HW_IP_VCN_ENC",
    "GSGPU_INFO_FW_SDMA",
    "GSGPU_FAMILY_GS",
];

trait CType {
    fn base() -> String;

    fn dims() -> String {
        String::new()
    }
}

macro_rules! c_scalars {
    ($($rust:ty => $c:literal),* $(,)?) => {
        $(impl CType for $rust {
            fn base() -> String {
                String::from($c)
            }
        })*
    };
}

c_scalars!(u32 => "__u32", u64 => "__u64", i32 => "__s32");

impl<T: CType, const N: usize> CType for [T; N] {
    fn base() -> String {
        T::base()
    }

    fn dims() -> String {
        format!("[{N}]{}", T::dims())
    }
}

#[derive(Debug)]
struct Fact {
    constant: Option<&'static str>,
    assertion: String,
}

impl Fact {
    fn layout(assertion: String) -> Self {
        Self {
            constant: None,
            assertion,
        }
    }

    fn c_lines(&self) -> String {
        let assertion = &self.assertion;
        let holds = format!("_Static_assert({assertion}, \"{assertion}\");\n");
        let Some(name) = self.constant else {
            return holds;
        };
        let libdrm = if LIBDRM_LACKS.contains(&name) {
            String::new()
        } else if let Some(&(_, libdrm_value)) =
            LIBDRM_DIFFERS.iter().find(|(differs, _)| *differs == name)
        {
            let libdrm_assertion = constant_assertion(name, libdrm_value);
            format!(
                "#ifndef {name}\n#error \"the libdrm copy no longer defines {name}\"\n#else\n\
                 _Static_assert({libdrm_assertion}, \"{libdrm_assertion}\");\n#endif\n"
            )
        } else {
            return holds;
        };
        format!("#ifndef {LIBDRM_COPY}\n{holds}#else\n{libdrm}#endif\n")
    }
}

#[derive(Debug)]
struct RustList {
    #[cfg(test)]
    kind: &'static str,
    #[cfg(test)]
    rust: &'static str,
    c_type: String,
    fields: Vec<(&'static str, &'static str)>,
}

macro_rules! constants {
    ($($name:ident),* $(,)?) => {
        [$((stringify!($name), i128::try_from(uapi::$name)?)),*]
    };
}

macro_rules! c_member {
    ($field:ident) => {
        stringify!($field).trim_start_matches("r#")
    };
    ($field:ident, $c_member:literal) => {
        $c_member
    };
}

macro_rules! uapi_layouts {
    ($($kind:tt $rust:ident = $c_type:expr, { $($field:ident $(= $c_member:literal)?),* $(,)? }),* $(,)?) => {
        $(impl CType for uapi::$rust {
            fn base() -> String {
                String::from($c_type)
            }
        })*

        fn rust_lists() -> Vec<RustList> {
            vec![$(RustList {
                #[cfg(test)]
                kind: stringify!($kind),
                #[cfg(test)]
                rust: stringify!($rust),
                c_type: <uapi::$rust as CType>::base(),
                fields: vec![$((stringify!($field), c_member!($field $(, $c_member)?))),*],
            }),*]
        }

        fn layouts() -> Vec<Fact> {
            let mut facts = Vec::new();
            $(
                let c_type = <uapi::$rust as CType>::base();
                facts.push(Fact::layout(format!("sizeof({c_type}) == {}", size_of::<uapi::$rust>())));
                facts.push(Fact::layout(format!("_Alignof({c_type}) == {}", align_of::<uapi::$rust>())));
                $(
                    let member = c_member!($field $(, $c_member)?);
                    facts.push(Fact::layout(format!(
                        "offsetof({c_type}, {member}) == {}",
                        offset_of!(uapi::$rust, $field),
                    )));
                    if let Some(fact) = member_type_fact(
                        &c_type,
                        member,
                        &field_spelling(|value: &uapi::$rust| &raw const value.$field),
                    ) {
                        facts.push(Fact::layout(fact));
                    }
                )*
            )*
            facts.extend(info_request_layout());
            facts
        }
    };
}

macro_rules! info_request {
    ($($member:ident),* $(,)?) => {
        const INFO_REQUEST_MEMBERS: &[&str] = &[$(stringify!($member)),*];

        fn info_request_layout() -> Vec<Fact> {
            let info = &<uapi::Info as CType>::base();
            let request_offset = offset_of!(uapi::Info, request);
            let mut facts = vec![Fact::layout(format!(
                "sizeof({info}) - offsetof({info}, mode_crtc) == {}",
                size_of::<uapi::InfoRequest>()
            ))];
            $(
                let member = stringify!($member);
                facts.push(Fact::layout(format!("offsetof({info}, {member}) == {request_offset}")));
                if let Some(fact) = member_type_fact(
                    info,
                    member,
                    &field_spelling(|request: &uapi::InfoRequest| &raw const request.$member),
                ) {
                    facts.push(Fact::layout(fact));
                }
            )*
            facts
        }
    };
}

info_request!(
    mode_crtc,
    query_hw_ip,
    read_mmr_reg,
    query_fw,
    vbios_info,
    sensor_info,
);

/// Checks the Rust uAPI against the kernel and libdrm copies of `gsgpu_drm.h`.
pub(crate) fn run(paths: &Paths) -> Result<(), Box<dyn Error>> {
    let kernel_header = paths.repo.join(KERNEL_HEADER);
    let libdrm_header = paths.repo.join(LIBDRM_HEADER);
    let libdrm_include = paths.sysroot().join("usr/include/libdrm");
    let preprocessors = Preprocessors {
        compilers: [Path::new(HOST_CC), &paths.cross_gcc()],
        include: &libdrm_include,
    };
    check_completeness(&kernel_header, &libdrm_header, &preprocessors)?;
    let out_dir = paths.workspace.join("target/uapi-layout");
    fs::create_dir_all(&out_dir)?;
    let [host_cc, cross_gcc] = preprocessors.compilers;
    let probes = [
        (host_cc, out_dir.join("host.c"), facts_source()?),
        (
            cross_gcc,
            out_dir.join(format!("{}.c", Paths::LOONGARCH)),
            loongarch_facts_source(paths)?,
        ),
    ];
    for (compiler, probe, source) in &probes {
        fs::write(probe, source)?;
        for (header, define) in [(&kernel_header, None), (&libdrm_header, Some(LIBDRM_COPY))] {
            let mut command = Command::new(compiler);
            command
                .args([C_STANDARD, "-fsyntax-only", "-Werror", "-I"])
                .arg(preprocessors.include)
                .arg("-include")
                .arg(header)
                .args(define.map(|define| format!("-D{define}")))
                .arg(probe);
            run_command(command)?;
        }
    }
    eprintln!(
        "uapi-layout: {} facts match {KERNEL_HEADER} and {LIBDRM_HEADER} on the host and {}",
        facts()?.len(),
        Paths::LOONGARCH
    );
    Ok(())
}

/// Prints the C facts of the Rust uAPI on this target.
pub(crate) fn print_facts() -> Result<(), Box<dyn Error>> {
    io::stdout().lock().write_all(facts_source()?.as_bytes())?;
    Ok(())
}

fn loongarch_facts_source(paths: &Paths) -> Result<String, Box<dyn Error>> {
    let stdout = capture_stdout(paths.cross_cargo(&[
        "run",
        "--quiet",
        "--locked",
        "--package",
        "xtask",
        "--target",
        Paths::LOONGARCH,
        "--",
        "uapi-facts",
    ]))?;
    Ok(String::from_utf8(stdout)?)
}

fn facts() -> Result<Vec<Fact>, Box<dyn Error>> {
    let mut facts: Vec<Fact> = constants()?
        .into_iter()
        .map(|(name, value)| Fact {
            constant: Some(name),
            assertion: constant_assertion(name, value),
        })
        .collect();
    facts.extend(layouts());
    Ok(facts)
}

fn constant_assertion(name: &str, value: i128) -> String {
    if value < 0 {
        format!("(long long)({name}) == {value}LL")
    } else {
        format!("(unsigned long long)({name}) == {value}ULL")
    }
}

fn facts_source() -> Result<String, Box<dyn Error>> {
    let asserts: String = facts()?.iter().map(Fact::c_lines).collect();
    Ok(format!("#include <stddef.h>\n{asserts}"))
}

fn check_completeness(
    kernel_header: &Path,
    libdrm_header: &Path,
    preprocessors: &Preprocessors<'_>,
) -> Result<(), Box<dyn Error>> {
    let rust = RustMirror::new()?;
    let kernel = CHeader::read_with_all(kernel_header, None, preprocessors)?;
    let libdrm = CHeader::read_with_all(
        libdrm_header,
        Some(&libdrm_header.with_file_name("drm.h")),
        preprocessors,
    )?;
    let mut problems: Vec<String> = header_only_problems(&kernel, &rust, &[])
        .into_iter()
        .chain(rust_only_problems(&kernel, &rust))
        .map(|problem| format!("{KERNEL_HEADER}: {problem}"))
        .collect();
    problems.extend(
        header_only_problems(&libdrm, &rust, LIBDRM_ONLY)
            .into_iter()
            .chain(libdrm_allowlist_problems(&libdrm))
            .map(|problem| format!("{LIBDRM_HEADER}: {problem}")),
    );
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the C headers and the Rust uAPI disagree:\n  {}",
            problems.join("\n  ")
        )
        .into())
    }
}

#[derive(Debug)]
struct Preprocessors<'a> {
    compilers: [&'a Path; 2],
    include: &'a Path,
}

impl Preprocessors<'_> {
    fn run(&self, compiler: &Path, file: &Path, flags: &[&str]) -> Result<String, Box<dyn Error>> {
        let output = Command::new(compiler)
            .arg(C_STANDARD)
            .args(flags)
            .arg("-I")
            .arg(self.include)
            .arg(file)
            .output()
            .map_err(|err| format!("cannot run {}: {err}", compiler.display()))?;
        if !output.status.success() {
            return Err(format!(
                "{} {} {} failed: {}",
                compiler.display(),
                flags.join(" "),
                file.display(),
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        Ok(String::from_utf8(output.stdout)?)
    }
}

#[derive(Debug)]
struct CHeader {
    types: ScannedHeader,
    macros: HeaderMacros,
}

impl CHeader {
    /// Reads a header with both compilers and requires them to agree.
    fn read_with_all(
        header: &Path,
        drm_h: Option<&Path>,
        preprocessors: &Preprocessors<'_>,
    ) -> Result<Self, Box<dyn Error>> {
        let drm_h = drm_h.map_or_else(|| preprocessors.include.join("drm.h"), Path::to_path_buf);
        let [first_compiler, other_compiler] = preprocessors.compilers;
        let first = Self::read(header, &drm_h, preprocessors, first_compiler)?;
        let other = Self::read(header, &drm_h, preprocessors, other_compiler)?;
        let difference: Vec<String> = first
            .summary()
            .symmetric_difference(&other.summary())
            .cloned()
            .collect();
        if !difference.is_empty() {
            return Err(format!(
                "{} reads {} differently from {}: {}",
                other_compiler.display(),
                header.display(),
                first_compiler.display(),
                difference.join(", ")
            )
            .into());
        }
        Ok(first)
    }

    fn read(
        header: &Path,
        drm_h: &Path,
        preprocessors: &Preprocessors<'_>,
        compiler: &Path,
    ) -> Result<Self, Box<dyn Error>> {
        let run = |file: &Path, flags: &[&str]| preprocessors.run(compiler, file, flags);
        let drm_files = included_files(&run(drm_h, &["-E"])?);
        let types = scan(&main_file_text(&run(header, &["-E"])?, &drm_files)?)?;
        let with_header = HeaderMacros::parse(&run(header, &["-E", "-dM"])?);
        let drm_only = HeaderMacros::parse(&run(drm_h, &["-E", "-dM"])?);
        Ok(Self {
            types,
            macros: HeaderMacros {
                object: &with_header.object - &drm_only.object,
                function: &with_header.function - &drm_only.function,
            },
        })
    }

    fn summary(&self) -> BTreeSet<String> {
        let macros = self
            .macros
            .object
            .iter()
            .map(|name| format!("define {name}"));
        let functions = self
            .macros
            .function
            .iter()
            .map(|name| format!("function-like macro {name}"));
        let constants = self
            .types
            .enum_constants
            .iter()
            .map(|name| format!("enum constant {name}"));
        let members = self.types.aggregates.iter().flat_map(|(c_type, members)| {
            members
                .iter()
                .map(move |member| format!("{c_type} member {member}"))
                .chain([c_type.clone()])
        });
        macros
            .chain(functions)
            .chain(constants)
            .chain(members)
            .collect()
    }
}

#[derive(Debug, Default)]
struct HeaderMacros {
    object: BTreeSet<String>,
    function: BTreeSet<String>,
}

impl HeaderMacros {
    fn parse(defines: &str) -> Self {
        let mut macros = Self::default();
        for definition in defines
            .lines()
            .filter_map(|line| line.strip_prefix("#define "))
        {
            let name_end = definition
                .find(|c: char| c != '_' && !c.is_ascii_alphanumeric())
                .unwrap_or(definition.len());
            let (name, rest) = definition.split_at(name_end);
            if rest.starts_with('(') {
                macros.function.insert(name.to_owned());
            } else if name != HEADER_GUARD {
                macros.object.insert(name.to_owned());
            }
        }
        macros
    }
}

#[derive(Debug)]
struct RustMirror {
    constants: BTreeSet<&'static str>,
    members: BTreeMap<String, BTreeSet<&'static str>>,
}

impl RustMirror {
    fn new() -> Result<Self, Box<dyn Error>> {
        let mut members: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
        for list in rust_lists() {
            members
                .entry(list.c_type)
                .or_default()
                .extend(list.fields.iter().map(|(_, c_member)| *c_member));
        }
        members
            .entry(<uapi::Info as CType>::base())
            .or_default()
            .extend(INFO_REQUEST_MEMBERS);
        Ok(Self {
            constants: constants()?.iter().map(|(name, _)| *name).collect(),
            members,
        })
    }
}

/// Lists the libdrm allowlist entries the libdrm copy contradicts.
fn libdrm_allowlist_problems(libdrm: &CHeader) -> Vec<String> {
    let is_enum_constant = |name: &str| libdrm.types.enum_constants.contains(name);
    let lacks_defined = LIBDRM_LACKS
        .iter()
        .filter(|name| libdrm.macros.object.contains(**name) || is_enum_constant(name))
        .map(|name| format!("{name} is on LIBDRM_LACKS, but the copy defines it"));
    let differs_as_enum = LIBDRM_DIFFERS
        .iter()
        .filter(|(name, _)| is_enum_constant(name))
        .map(|(name, _)| {
            format!("{name} is on LIBDRM_DIFFERS, but the copy defines it as an enum constant")
        });
    lacks_defined.chain(differs_as_enum).collect()
}

/// Lists what the header has and Rust does not mirror.
fn header_only_problems(header: &CHeader, rust: &RustMirror, only_here: &[&str]) -> Vec<String> {
    let mut missing: Vec<(String, String)> = Vec::new();
    for name in header
        .macros
        .object
        .iter()
        .chain(&header.types.enum_constants)
    {
        if !rust.constants.contains(name.as_str()) {
            missing.push((name.clone(), format!("{name} has no Rust constant")));
        }
    }
    for name in &header.macros.function {
        if !FUNCTION_MACROS.contains(&name.as_str()) {
            missing.push((
                name.clone(),
                format!("function-like macro {name} is not on the allowlist"),
            ));
        }
    }
    for (c_type, c_members) in &header.types.aggregates {
        let Some(rust_members) = rust.members.get(c_type) else {
            missing.push((c_type.clone(), format!("{c_type} has no Rust mirror")));
            continue;
        };
        for member in c_members
            .iter()
            .filter(|member| !rust_members.contains(member.as_str()))
        {
            missing.push((
                format!("{c_type}.{member}"),
                format!("{c_type} member {member} has no Rust mirror"),
            ));
        }
    }
    let allowed: BTreeSet<&str> = missing
        .iter()
        .map(|(key, _)| key.as_str())
        .filter(|key| only_here.contains(key))
        .collect();
    let mut problems: Vec<String> = missing
        .iter()
        .filter(|(key, _)| !allowed.contains(key.as_str()))
        .map(|(_, problem)| problem.clone())
        .collect();
    problems.extend(
        only_here
            .iter()
            .filter(|key| !allowed.contains(*key))
            .map(|key| format!("{key} is allowlisted, but it is not only in this header")),
    );
    problems
}

/// Lists what Rust mirrors and the header lacks.
fn rust_only_problems(header: &CHeader, rust: &RustMirror) -> Vec<String> {
    let mut problems = Vec::new();
    for name in FUNCTION_MACROS {
        if !header.macros.function.contains(*name) {
            problems.push(format!("allowlisted function-like macro {name} is gone"));
        }
    }
    for (c_type, rust_members) in &rust.members {
        let Some(c_members) = header.types.aggregates.get(c_type) else {
            problems.push(format!(
                "{c_type} is listed in Rust, but the header lacks it"
            ));
            continue;
        };
        for member in rust_members
            .iter()
            .filter(|member| !c_members.contains(**member))
        {
            problems.push(format!(
                "Rust lists {c_type} member {member}, which the header lacks"
            ));
        }
    }
    problems
}

/// Emits a type-compatibility fact for a member, or None when the mirrored spelling equals the member's header type, since that fact would be a tautology and the member's own layout facts are emitted separately.
fn member_type_fact(c_type: &str, member: &str, spelling: &str) -> Option<String> {
    let lhs = anonymous(c_type, member);
    if lhs == spelling {
        return None;
    }
    Some(format!("__builtin_types_compatible_p({lhs}, {spelling})"))
}

/// Spells a mirrored field's C type for the type-compatibility fact. The _project closure is never called. It carries the field's type F through fn-pointer coercion.
fn field_spelling<T, F: CType>(_project: fn(&T) -> *const F) -> String {
    format!("{}{}", F::base(), F::dims())
}

#[expect(clippy::too_many_lines, reason = "one line per mirrored header define")]
fn constants() -> Result<Vec<(&'static str, i128)>, Box<dyn Error>> {
    Ok(constants![
        DRM_GSGPU_GEM_CREATE,
        DRM_GSGPU_GEM_MMAP,
        DRM_GSGPU_CTX,
        DRM_GSGPU_BO_LIST,
        DRM_GSGPU_CS,
        DRM_GSGPU_INFO,
        DRM_GSGPU_GEM_METADATA,
        DRM_GSGPU_GEM_WAIT_IDLE,
        DRM_GSGPU_GEM_VA,
        DRM_GSGPU_WAIT_CS,
        DRM_GSGPU_GEM_OP,
        DRM_GSGPU_GEM_USERPTR,
        DRM_GSGPU_WAIT_FENCES,
        DRM_GSGPU_VM,
        DRM_GSGPU_FENCE_TO_HANDLE,
        DRM_GSGPU_SCHED,
        DRM_GSGPU_HWSEMA_OP,
        DRM_IOCTL_GSGPU_GEM_CREATE,
        DRM_IOCTL_GSGPU_GEM_MMAP,
        DRM_IOCTL_GSGPU_CTX,
        DRM_IOCTL_GSGPU_BO_LIST,
        DRM_IOCTL_GSGPU_CS,
        DRM_IOCTL_GSGPU_INFO,
        DRM_IOCTL_GSGPU_GEM_METADATA,
        DRM_IOCTL_GSGPU_GEM_WAIT_IDLE,
        DRM_IOCTL_GSGPU_GEM_VA,
        DRM_IOCTL_GSGPU_WAIT_CS,
        DRM_IOCTL_GSGPU_GEM_OP,
        DRM_IOCTL_GSGPU_GEM_USERPTR,
        DRM_IOCTL_GSGPU_WAIT_FENCES,
        DRM_IOCTL_GSGPU_VM,
        DRM_IOCTL_GSGPU_FENCE_TO_HANDLE,
        DRM_IOCTL_GSGPU_SCHED,
        DRM_IOCTL_GSGPU_HWSEMA_OP,
        GSGPU_GEM_DOMAIN_CPU,
        GSGPU_GEM_DOMAIN_GTT,
        GSGPU_GEM_DOMAIN_VRAM,
        GSGPU_GEM_DOMAIN_GDS,
        GSGPU_GEM_DOMAIN_GWS,
        GSGPU_GEM_DOMAIN_OA,
        GSGPU_GEM_DOMAIN_MASK,
        GSGPU_GEM_CREATE_CPU_ACCESS_REQUIRED,
        GSGPU_GEM_CREATE_NO_CPU_ACCESS,
        GSGPU_GEM_CREATE_CPU_GTT_USWC,
        GSGPU_GEM_CREATE_VRAM_CLEARED,
        GSGPU_GEM_CREATE_SHADOW,
        GSGPU_GEM_CREATE_VRAM_CONTIGUOUS,
        GSGPU_GEM_CREATE_VM_ALWAYS_VALID,
        GSGPU_GEM_CREATE_EXPLICIT_SYNC,
        GSGPU_GEM_CREATE_MQD_GFX9,
        GSGPU_GEM_CREATE_COMPRESSED_MASK,
        GSGPU_BO_LIST_OP_CREATE,
        GSGPU_BO_LIST_OP_DESTROY,
        GSGPU_BO_LIST_OP_UPDATE,
        GSGPU_CTX_OP_ALLOC_CTX,
        GSGPU_CTX_OP_FREE_CTX,
        GSGPU_CTX_OP_QUERY_STATE,
        GSGPU_CTX_OP_QUERY_STATE2,
        GSGPU_CTX_NO_RESET,
        GSGPU_CTX_GUILTY_RESET,
        GSGPU_CTX_INNOCENT_RESET,
        GSGPU_CTX_UNKNOWN_RESET,
        GSGPU_CTX_QUERY2_FLAGS_RESET,
        GSGPU_CTX_QUERY2_FLAGS_VRAMLOST,
        GSGPU_CTX_QUERY2_FLAGS_GUILTY,
        GSGPU_CTX_PRIORITY_UNSET,
        GSGPU_CTX_PRIORITY_VERY_LOW,
        GSGPU_CTX_PRIORITY_LOW,
        GSGPU_CTX_PRIORITY_NORMAL,
        GSGPU_CTX_PRIORITY_HIGH,
        GSGPU_CTX_PRIORITY_VERY_HIGH,
        GSGPU_VM_OP_RESERVE_VMID,
        GSGPU_VM_OP_UNRESERVE_VMID,
        GSGPU_SCHED_OP_PROCESS_PRIORITY_OVERRIDE,
        GSGPU_GEM_USERPTR_READONLY,
        GSGPU_GEM_USERPTR_ANONONLY,
        GSGPU_GEM_USERPTR_VALIDATE,
        GSGPU_GEM_USERPTR_REGISTER,
        GSGPU_TILING_ARRAY_MODE_SHIFT,
        GSGPU_TILING_ARRAY_MODE_MASK,
        GSGPU_TILING_PIPE_CONFIG_SHIFT,
        GSGPU_TILING_PIPE_CONFIG_MASK,
        GSGPU_TILING_TILE_SPLIT_SHIFT,
        GSGPU_TILING_TILE_SPLIT_MASK,
        GSGPU_TILING_MICRO_TILE_MODE_SHIFT,
        GSGPU_TILING_MICRO_TILE_MODE_MASK,
        GSGPU_TILING_BANK_WIDTH_SHIFT,
        GSGPU_TILING_BANK_WIDTH_MASK,
        GSGPU_TILING_BANK_HEIGHT_SHIFT,
        GSGPU_TILING_BANK_HEIGHT_MASK,
        GSGPU_TILING_MACRO_TILE_ASPECT_SHIFT,
        GSGPU_TILING_MACRO_TILE_ASPECT_MASK,
        GSGPU_TILING_NUM_BANKS_SHIFT,
        GSGPU_TILING_NUM_BANKS_MASK,
        GSGPU_TILING_SWIZZLE_MODE_SHIFT,
        GSGPU_TILING_SWIZZLE_MODE_MASK,
        GSGPU_GEM_METADATA_OP_SET_METADATA,
        GSGPU_GEM_METADATA_OP_GET_METADATA,
        GSGPU_GEM_OP_GET_GEM_CREATE_INFO,
        GSGPU_GEM_OP_SET_PLACEMENT,
        GSGPU_VA_OP_MAP,
        GSGPU_VA_OP_UNMAP,
        GSGPU_VA_OP_CLEAR,
        GSGPU_VA_OP_REPLACE,
        GSGPU_VM_DELAY_UPDATE,
        GSGPU_VM_PAGE_READABLE,
        GSGPU_VM_PAGE_WRITEABLE,
        GSGPU_VM_PAGE_EXECUTABLE,
        GSGPU_VM_PAGE_PRT,
        GSGPU_VM_MTYPE_MASK,
        GSGPU_VM_MTYPE_DEFAULT,
        GSGPU_VM_MTYPE_NC,
        GSGPU_VM_MTYPE_WC,
        GSGPU_VM_MTYPE_CC,
        GSGPU_VM_MTYPE_UC,
        GSGPU_HW_IP_GFX,
        GSGPU_HW_IP_DMA,
        GSGPU_HW_IP_NUM,
        GSGPU_HW_IP_INSTANCE_MAX_COUNT,
        GSGPU_CHUNK_ID_IB,
        GSGPU_CHUNK_ID_FENCE,
        GSGPU_CHUNK_ID_DEPENDENCIES,
        GSGPU_CHUNK_ID_SYNCOBJ_IN,
        GSGPU_CHUNK_ID_SYNCOBJ_OUT,
        GSGPU_CHUNK_ID_BO_HANDLES,
        GSGPU_IB_FLAG_CE,
        GSGPU_IB_FLAG_PREAMBLE,
        GSGPU_IB_FLAG_PREEMPT,
        GSGPU_IB_FLAG_TC_WB_NOT_INVALIDATE,
        GSGPU_FENCE_TO_HANDLE_GET_SYNCOBJ,
        GSGPU_FENCE_TO_HANDLE_GET_SYNCOBJ_FD,
        GSGPU_FENCE_TO_HANDLE_GET_SYNC_FILE_FD,
        GSGPU_IDS_FLAGS_FUSION,
        GSGPU_IDS_FLAGS_PREEMPTION,
        GSGPU_INFO_ACCEL_WORKING,
        GSGPU_INFO_CRTC_FROM_ID,
        GSGPU_INFO_HW_IP_INFO,
        GSGPU_INFO_HW_IP_COUNT,
        GSGPU_INFO_TIMESTAMP,
        GSGPU_INFO_FW_VERSION,
        GSGPU_INFO_NUM_BYTES_MOVED,
        GSGPU_INFO_VRAM_USAGE,
        GSGPU_INFO_GTT_USAGE,
        GSGPU_INFO_GDS_CONFIG,
        GSGPU_INFO_VRAM_GTT,
        GSGPU_INFO_READ_MMR_REG,
        GSGPU_INFO_DEV_INFO,
        GSGPU_INFO_VIS_VRAM_USAGE,
        GSGPU_INFO_NUM_EVICTIONS,
        GSGPU_INFO_MEMORY,
        GSGPU_INFO_VCE_CLOCK_TABLE,
        GSGPU_INFO_VBIOS,
        GSGPU_INFO_NUM_HANDLES,
        GSGPU_INFO_SENSOR,
        GSGPU_INFO_NUM_VRAM_CPU_PAGE_FAULTS,
        GSGPU_INFO_VRAM_LOST_COUNTER,
        GSGPU_INFO_FW_VCE,
        GSGPU_INFO_FW_UVD,
        GSGPU_INFO_FW_GMC,
        GSGPU_INFO_FW_GFX_ME,
        GSGPU_INFO_FW_GFX_PFP,
        GSGPU_INFO_FW_GFX_CE,
        GSGPU_INFO_FW_GFX_RLC,
        GSGPU_INFO_FW_GFX_MEC,
        GSGPU_INFO_FW_SMC,
        GSGPU_INFO_FW_XDMA,
        GSGPU_INFO_FW_SOS,
        GSGPU_INFO_FW_ASD,
        GSGPU_INFO_FW_VCN,
        GSGPU_INFO_FW_GFX_RLC_RESTORE_LIST_CNTL,
        GSGPU_INFO_FW_GFX_RLC_RESTORE_LIST_GPM_MEM,
        GSGPU_INFO_FW_GFX_RLC_RESTORE_LIST_SRM_MEM,
        GSGPU_INFO_VBIOS_SIZE,
        GSGPU_INFO_VBIOS_IMAGE,
        GSGPU_INFO_SENSOR_GFX_SCLK,
        GSGPU_INFO_SENSOR_GFX_MCLK,
        GSGPU_INFO_SENSOR_GPU_TEMP,
        GSGPU_INFO_SENSOR_GPU_LOAD,
        GSGPU_INFO_SENSOR_GPU_AVG_POWER,
        GSGPU_INFO_SENSOR_VDDNB,
        GSGPU_INFO_SENSOR_VDDGFX,
        GSGPU_INFO_SENSOR_STABLE_PSTATE_GFX_SCLK,
        GSGPU_INFO_SENSOR_STABLE_PSTATE_GFX_MCLK,
        GSGPU_INFO_MMR_SE_INDEX_SHIFT,
        GSGPU_INFO_MMR_SE_INDEX_MASK,
        GSGPU_INFO_MMR_SH_INDEX_SHIFT,
        GSGPU_INFO_MMR_SH_INDEX_MASK,
        GSGPU_VRAM_TYPE_UNKNOWN,
        GSGPU_VRAM_TYPE_GDDR1,
        GSGPU_VRAM_TYPE_DDR2,
        GSGPU_VRAM_TYPE_GDDR3,
        GSGPU_VRAM_TYPE_GDDR4,
        GSGPU_VRAM_TYPE_GDDR5,
        GSGPU_VRAM_TYPE_HBM,
        GSGPU_VRAM_TYPE_DDR3,
        GSGPU_VRAM_TYPE_DDR4,
        GSGPU_VCE_CLOCK_TABLE_ENTRIES,
        GSGPU_HW_SEMA_GET,
        GSGPU_HW_SEMA_PUT,
        GSGPU_FAMILY_UNKNOWN,
        GSGPU_FAMILY_SI,
        GSGPU_FAMILY_CI,
        GSGPU_FAMILY_KV,
        GSGPU_FAMILY_VI,
        GSGPU_FAMILY_CZ,
        GSGPU_FAMILY_AI,
        GSGPU_FAMILY_RV,
    ]
    .to_vec())
}

uapi_layouts! {
    struct GemCreateIn = "struct drm_gsgpu_gem_create_in", { bo_size, alignment, domains, domain_flags },
    struct GemCreateOut = "struct drm_gsgpu_gem_create_out", { handle, pad = "_pad" },
    union GemCreate = "union drm_gsgpu_gem_create", { r#in, out },
    struct BoListIn = "struct drm_gsgpu_bo_list_in", { operation, list_handle, bo_number, bo_info_size, bo_info_ptr },
    struct BoListEntry = "struct drm_gsgpu_bo_list_entry", { bo_handle, bo_priority },
    struct BoListOut = "struct drm_gsgpu_bo_list_out", { list_handle, pad = "_pad" },
    union BoList = "union drm_gsgpu_bo_list", { r#in, out },
    struct CtxIn = "struct drm_gsgpu_ctx_in", { op, flags, ctx_id, priority },
    struct CtxOutAlloc = anonymous("union drm_gsgpu_ctx_out", "alloc"), { ctx_id, pad = "_pad" },
    struct CtxOutState = anonymous("union drm_gsgpu_ctx_out", "state"), { flags, hangs, reset_status },
    union CtxOut = "union drm_gsgpu_ctx_out", { alloc, state },
    union Ctx = "union drm_gsgpu_ctx", { r#in, out },
    struct VmIn = "struct drm_gsgpu_vm_in", { op, flags },
    struct VmOut = "struct drm_gsgpu_vm_out", { flags },
    union Vm = "union drm_gsgpu_vm", { r#in, out },
    struct SchedIn = "struct drm_gsgpu_sched_in", { op, fd, priority, flags },
    union Sched = "union drm_gsgpu_sched", { r#in },
    struct GemUserptr = "struct drm_gsgpu_gem_userptr", { addr, size, flags, handle },
    struct GemMetadataData = anonymous("struct drm_gsgpu_gem_metadata", "data"), { flags, tiling_info, data_size_bytes, data },
    struct GemMetadata = "struct drm_gsgpu_gem_metadata", { handle, op, data },
    struct GemMmapIn = "struct drm_gsgpu_gem_mmap_in", { handle, pad = "_pad" },
    struct GemMmapOut = "struct drm_gsgpu_gem_mmap_out", { addr_ptr },
    union GemMmap = "union drm_gsgpu_gem_mmap", { r#in, out },
    struct GemWaitIdleIn = "struct drm_gsgpu_gem_wait_idle_in", { handle, flags, timeout },
    struct GemWaitIdleOut = "struct drm_gsgpu_gem_wait_idle_out", { status, domain },
    union GemWaitIdle = "union drm_gsgpu_gem_wait_idle", { r#in, out },
    struct WaitCsIn = "struct drm_gsgpu_wait_cs_in", { handle, timeout, ip_type, ip_instance, ring, ctx_id },
    struct WaitCsOut = "struct drm_gsgpu_wait_cs_out", { status },
    union WaitCs = "union drm_gsgpu_wait_cs", { r#in, out },
    struct Fence = "struct drm_gsgpu_fence", { ctx_id, ip_type, ip_instance, ring, seq_no },
    struct WaitFencesIn = "struct drm_gsgpu_wait_fences_in", { fences, fence_count, wait_all, timeout_ns },
    struct WaitFencesOut = "struct drm_gsgpu_wait_fences_out", { status, first_signaled },
    union WaitFences = "union drm_gsgpu_wait_fences", { r#in, out },
    struct GemOp = "struct drm_gsgpu_gem_op", { handle, op, value },
    struct GemVa = "struct drm_gsgpu_gem_va", { handle, pad = "_pad", operation, flags, va_address, offset_in_bo, map_size },
    struct CsChunk = "struct drm_gsgpu_cs_chunk", { chunk_id, length_dw, chunk_data },
    struct CsIn = "struct drm_gsgpu_cs_in", { ctx_id, bo_list_handle, num_chunks, pad = "_pad", chunks },
    struct CsOut = "struct drm_gsgpu_cs_out", { handle },
    union Cs = "union drm_gsgpu_cs", { r#in, out },
    struct CsChunkIb = "struct drm_gsgpu_cs_chunk_ib", { pad = "_pad", flags, va_start, ib_bytes, ip_type, ip_instance, ring },
    struct CsChunkDep = "struct drm_gsgpu_cs_chunk_dep", { ip_type, ip_instance, ring, ctx_id, handle },
    struct CsChunkFence = "struct drm_gsgpu_cs_chunk_fence", { handle, offset },
    struct CsChunkSem = "struct drm_gsgpu_cs_chunk_sem", { handle },
    struct FenceToHandleIn = anonymous("union drm_gsgpu_fence_to_handle", "in"), { fence, what, pad },
    struct FenceToHandleOut = anonymous("union drm_gsgpu_fence_to_handle", "out"), { handle },
    union FenceToHandle = "union drm_gsgpu_fence_to_handle", { r#in, out },
    union CsChunkData = "struct drm_gsgpu_cs_chunk_data", { ib_data, fence_data },
    struct QueryFw = "struct drm_gsgpu_query_fw", { fw_type, ip_instance, index, pad = "_pad" },
    struct InfoModeCrtc = anonymous("struct drm_gsgpu_info", "mode_crtc"), { id, pad = "_pad" },
    struct InfoQueryHwIp = anonymous("struct drm_gsgpu_info", "query_hw_ip"), { r#type, ip_instance },
    struct InfoReadMmrReg = anonymous("struct drm_gsgpu_info", "read_mmr_reg"), { dword_offset, count, instance, flags },
    struct InfoVbios = anonymous("struct drm_gsgpu_info", "vbios_info"), { r#type, offset },
    struct InfoSensor = anonymous("struct drm_gsgpu_info", "sensor_info"), { r#type },
    partial Info = "struct drm_gsgpu_info", { return_pointer, return_size, query },
    struct InfoGds = "struct drm_gsgpu_info_gds", {
        gds_gfx_partition_size, compute_partition_size, gds_total_size, gws_per_gfx_partition,
        gws_per_compute_partition, oa_per_gfx_partition, oa_per_compute_partition, pad = "_pad",
    },
    struct InfoVramGtt = "struct drm_gsgpu_info_vram_gtt", { vram_size, vram_cpu_accessible_size, gtt_size },
    struct HeapInfo = "struct drm_gsgpu_heap_info", { total_heap_size, usable_heap_size, heap_usage, max_allocation },
    struct MemoryInfo = "struct drm_gsgpu_memory_info", { vram, cpu_accessible_vram, gtt },
    struct InfoFirmware = "struct drm_gsgpu_info_firmware", { ver, feature },
    struct InfoDevice = "struct drm_gsgpu_info_device", {
        device_id, chip_rev, external_rev, pci_rev, family, num_shader_engines,
        num_shader_arrays_per_engine, gpu_counter_freq, max_engine_clock, max_memory_clock,
        cu_active_number, cu_ao_mask, cu_bitmap, enabled_rb_pipes_mask, num_rb_pipes,
        num_hw_gfx_contexts, pad = "_pad", ids_flags, virtual_address_offset, virtual_address_max,
        virtual_address_alignment, pte_fragment_size, gart_page_size, ce_ram_size, vram_type,
        vram_bit_width, vce_harvest_config, gc_double_offchip_lds_buf, prim_buf_gpu_addr,
        pos_buf_gpu_addr, cntl_sb_buf_gpu_addr, param_buf_gpu_addr, prim_buf_size, pos_buf_size,
        cntl_sb_buf_size, param_buf_size, wave_front_size, num_shader_visible_vgprs, num_cu_per_sh,
        num_tcc_blocks, gs_vgt_table_depth, gs_prim_buffer_depth, max_gs_waves_per_vgt,
        pad1 = "_pad1", cu_ao_bitmap, high_va_offset, high_va_max,
    },
    struct InfoHwIp = "struct drm_gsgpu_info_hw_ip", {
        hw_ip_version_major, hw_ip_version_minor, capabilities_flags, ib_start_alignment,
        ib_size_alignment, available_rings, pad = "_pad",
    },
    struct InfoNumHandles = "struct drm_gsgpu_info_num_handles", { uvd_max_handles, uvd_used_handles },
    struct InfoVceClockTableEntry = "struct drm_gsgpu_info_vce_clock_table_entry", { sclk, mclk, eclk, pad },
    struct InfoVceClockTable = "struct drm_gsgpu_info_vce_clock_table", { entries, num_valid_entries, pad },
    struct HwSema = "struct drm_gsgpu_hw_sema", { id, ctx_id, ops },
}

#[cfg(test)]
mod tests;
