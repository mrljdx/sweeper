//! Each root is a documented tool-owned location. Mixed stores used by installed
//! environments stay measurable, with selection disabled at both model and cleaner.
use super::{Root, Rule, Select};
use Select::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub enum CacheLanguage {
    Jvm,
    Kotlin,
    Scala,
    JavaScript,
    Rust,
    Swift,
    Python,
    Go,
    Cpp,
    DotNet,
    Ruby,
    Php,
    Dart,
    Haskell,
    Beam,
    Zig,
    R,
    System,
}

impl CacheLanguage {
    pub fn label(self, english: bool) -> &'static str {
        use CacheLanguage::*;
        match self {
            Jvm if english => "Java / Shared JVM",
            Jvm => "Java / JVM 共享缓存",
            Kotlin => "Kotlin",
            Scala => "Scala",
            JavaScript => "JavaScript / TypeScript",
            Rust => "Rust",
            Swift => "Swift / Objective-C",
            Python => "Python",
            Go => "Go",
            Cpp => "C / C++",
            DotNet => "C# / .NET",
            Ruby => "Ruby",
            Php => "PHP",
            Dart => "Dart / Flutter",
            Haskell => "Haskell",
            Beam => "Elixir / Erlang",
            Zig => "Zig",
            R => "R",
            System if english => "System tools",
            System => "系统工具",
        }
    }
}

// Runtime detection records a product even if its separate package manager is absent.
pub(super) const RUNTIMES: &[(CacheLanguage, &str, &str)] = &[
    (CacheLanguage::Jvm, "Java", "java"),
    (CacheLanguage::Kotlin, "Kotlin", "kotlinc"),
    (CacheLanguage::Scala, "Scala", "scala"),
    (CacheLanguage::JavaScript, "Node.js", "node"),
    (
        CacheLanguage::Python,
        "Python",
        if cfg!(windows) { "python" } else { "python3" },
    ),
    (CacheLanguage::Swift, "Swift", "swift"),
    (CacheLanguage::Ruby, "Ruby", "ruby"),
    (CacheLanguage::Php, "PHP", "php"),
    (CacheLanguage::Haskell, "GHC", "ghc"),
    (CacheLanguage::Beam, "Elixir", "elixir"),
    (CacheLanguage::Beam, "Erlang", "erl"),
    (CacheLanguage::R, "R", "R"),
];

pub(super) fn command(tool: &str) -> &'static str {
    match tool {
        "Gradle" => "gradle",
        "Maven" => "mvn",
        "Kotlin/Native" => "konanc",
        "Coursier" => "cs",
        "Cargo" => "cargo",
        "Rustup" => "rustup",
        "Xcode" => "xcodebuild",
        "CocoaPods" => "pod",
        "Homebrew" => "brew",
        "npm" => "npm",
        "pnpm" => "pnpm",
        "pip" => "pip3",
        "uv" => "uv",
        "Poetry" => "poetry",
        "Go" => "go",
        "ccache" => "ccache",
        "Clang" => "clang",
        "Conan" => "conan",
        "NuGet" => "dotnet",
        "RubyGems" => "gem",
        "Composer" => "composer",
        "pub" => "dart",
        "Cabal" => "cabal",
        "Hex" => "",
        "Zig" => "zig",
        "pkgcache" => "",
        _ => "",
    }
}

const fn platform(mac: &'static str, unix: &'static str, windows: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else if cfg!(windows) {
        windows
    } else {
        unix
    }
}
const fn root(tool_env: &'static str, default: &'static str) -> Root {
    Root { tool_env, default }
}

const GRADLE: Root = root("GRADLE_USER_HOME", "home/.gradle");
const KONAN: Root = root("KONAN_DATA_DIR", "home/.konan");
const CARGO: Root = root("CARGO_HOME", "home/.cargo");
const PUB: Root = root(
    "PUB_CACHE",
    platform("home/.pub-cache", "home/.pub-cache", "cache/Pub/Cache"),
);
const UV: Root = root(
    "UV_CACHE_DIR",
    platform("xdg/uv", "xdg/uv", "cache/uv/cache"),
);
const PIP: Root = root(
    "PIP_CACHE_DIR",
    platform("cache/pip", "cache/pip", "cache/pip/Cache"),
);

macro_rules! rule {
    ($tool:literal, $language:ident, $name:literal, $english:literal, $root:expr, $suffix:literal,
     $select:expr, $readonly:literal, $zh:literal, $en:literal) => {
        rule!($tool, $language, $name, $english, $root, $suffix, $select, $readonly, None, $zh, $en)
    };
    ($tool:literal, $language:ident, $name:literal, $english:literal, $root:expr, $suffix:literal,
     $select:expr, $readonly:literal, $cmd:expr, $zh:literal, $en:literal) => {
        Rule {
            tool: $tool,
            language: CacheLanguage::$language,
            name: $name,
            english_name: $english,
            ecosystem: $tool,
            root: $root,
            suffix: $suffix,
            split: !matches!($select, Whole),
            select: $select,
            inspect_only: $readonly,
            safe_command: $cmd,
            purpose: [$zh, $en],
        }
    };
}

pub const RULES: &[Rule] = &[
    // Gradle directory layout and Maven Resolver's mixed local/remote local repository.
    // https://docs.gradle.org/current/userguide/directory_layout.html
    // https://maven.apache.org/resolver/local-repository.html
    rule!(
        "Gradle",
        Jvm,
        "Gradle 构建缓存",
        "Gradle Build Cache",
        GRADLE,
        "caches/build-cache-1",
        Whole,
        false,
        "Gradle 按键存储的任务输出，可在后续构建时重新生成。",
        "Gradle regenerates these cached task outputs on later builds."
    ),
    rule!(
        "Gradle",
        Jvm,
        "Gradle 依赖下载",
        "Gradle Dependency Downloads",
        GRADLE,
        "caches/modules-2/files-2.1",
        Folders,
        false,
        "按依赖组统计远端制品，下次构建可能需要联网下载。",
        "Downloaded artifacts grouped by dependency group. A later build may need network access."
    ),
    rule!(
        "Gradle",
        Jvm,
        "Gradle Wrapper 发行包",
        "Gradle Wrapper Distributions",
        GRADLE,
        "wrapper/dists",
        Folders,
        false,
        "按版本统计 Gradle Wrapper 下载的发行包，下次使用时重新下载。",
        "Gradle Wrapper downloads these distributions again when needed."
    ),
    rule!(
        "Gradle",
        Jvm,
        "Gradle 制品转换缓存",
        "Gradle Artifact Transforms",
        GRADLE,
        "caches",
        Versioned(&["transforms-", "jars-"]),
        false,
        "Gradle 从原始依赖生成的 JAR 与转换结果。",
        "Gradle regenerates transformed JARs and other outputs from dependencies."
    ),
    rule!(
        "Gradle",
        Jvm,
        "Gradle 版本转换缓存",
        "Gradle Versioned Transforms",
        GRADLE,
        "caches",
        VersionsWith("transforms"),
        false,
        "各版本 Gradle 的依赖转换产物，活跃版本默认保留防重编。",
        "Per-version artifact transform outputs; active versions are kept by default."
    ),
    rule!(
        "Gradle",
        Jvm,
        "Gradle 守护进程日志",
        "Gradle Daemon Logs",
        GRADLE,
        "daemon",
        VersionsWithFiles(&[".out.log"]),
        false,
        "历史 Gradle Daemon 运行日志，零构建与流量代价，可安全清理。",
        "Historical Gradle daemon log files with zero rebuild or download cost."
    ),
    rule!(
        "Gradle",
        Jvm,
        "Gradle 临时文件",
        "Gradle Temporary Files",
        GRADLE,
        ".tmp",
        Whole,
        false,
        "Gradle 中断任务残留的临时目录，可安全清理。",
        "Stale temporary directory left behind by Gradle builds."
    ),
    rule!(
        "Maven",
        Jvm,
        "Maven 本地仓库",
        "Maven Local Repository",
        root("", "home/.m2"),
        "repository",
        Folders,
        true,
        "本地仓库可能含有自行发布的唯一制品，按目录查看实际占用。",
        "This repository can hold locally installed artifacts. Its folders are available for inspection."
    ),
    rule!(
        "Maven",
        Jvm,
        "Maven Wrapper 发行包",
        "Maven Wrapper Downloads",
        root("MAVEN_USER_HOME", "home/.m2"),
        "wrapper/dists",
        Folders,
        false,
        "Maven Wrapper 可按项目配置重新下载发行包。",
        "Maven Wrapper can download these distributions again using the project configuration."
    ),
    rule!(
        "Kotlin/Native",
        Kotlin,
        "Kotlin/Native 编译缓存",
        "Kotlin/Native Compiler Cache",
        KONAN,
        "cache",
        Whole,
        false,
        "Kotlin/Native 编译器生成的可重建缓存。",
        "The Kotlin/Native compiler regenerates its cached outputs."
    ),
    rule!(
        "Kotlin/Native",
        Kotlin,
        "Kotlin/Native 依赖下载缓存",
        "Kotlin/Native Download Cache",
        KONAN,
        "dependencies/cache",
        Whole,
        false,
        "Kotlin/Native 已下载的依赖归档，可以重新获取。",
        "Kotlin/Native can fetch these downloaded dependency archives again."
    ),
    // https://get-coursier.io/docs/cache
    rule!(
        "Coursier",
        Scala,
        "Coursier 远端制品",
        "Coursier Remote Artifacts",
        root(
            "COURSIER_CACHE",
            platform(
                "cache/Coursier/v1",
                "cache/coursier/v1",
                "cache/Coursier/Cache/v1"
            )
        ),
        "https",
        Domain,
        false,
        "按 HTTPS 仓库统计 sbt 与 Coursier 下载的依赖。",
        "Dependencies downloaded by sbt and Coursier, grouped by HTTPS repository."
    ),
    // https://doc.rust-lang.org/cargo/guide/cargo-home.html
    rule!(
        "Cargo",
        Rust,
        "Cargo 压缩包",
        "Cargo Package Archives",
        CARGO,
        "registry/cache",
        NestedFiles(&[".crate"]),
        false,
        "按单个 crate 归档统计，自动与工作区 Cargo.lock 交叉比对保护锁版本。",
        "Downloaded .crate archives cross-referenced against workspace Cargo.lock files."
    ),
    rule!(
        "Cargo",
        Rust,
        "Cargo 依赖源码缓存",
        "Cargo Package Sources",
        CARGO,
        "registry/src",
        NestedFolders,
        false,
        "按解压 crate 源码目录统计，自动保护 Cargo.lock 活跃依赖版本。",
        "Unpacked crate source directories cross-referenced against workspace Cargo.lock."
    ),
    rule!(
        "Rustup",
        Rust,
        "Rustup 下载",
        "Rustup Downloads",
        root("RUSTUP_HOME", "home/.rustup"),
        "downloads",
        Whole,
        false,
        "Rustup 安装包的下载缓存，可重新获取。",
        "Rustup can fetch these cached toolchain downloads again."
    ),
    #[cfg(target_os = "macos")]
    rule!(
        "Xcode",
        Swift,
        "Xcode DerivedData",
        "Xcode Derived Data",
        root("", "home/Library/Developer/Xcode"),
        "DerivedData",
        XcodeFolders,
        false,
        "按目录统计 Xcode 构建产物和索引，下次构建时重建。",
        "Xcode regenerates these derived build products and indexes."
    ),
    #[cfg(target_os = "macos")]
    rule!(
        "CocoaPods",
        Swift,
        "CocoaPods 下载",
        "CocoaPods Downloads",
        root("", "cache/CocoaPods"),
        "Pods/Release",
        Folders,
        false,
        "CocoaPods 从发布版本下载的 Pod，可以重新获取。",
        "CocoaPods can fetch downloaded release pods again."
    ),
    #[cfg(target_os = "macos")]
    rule!(
        "Homebrew",
        System,
        "Homebrew 下载",
        "Homebrew Downloads",
        root("HOMEBREW_CACHE", "cache/Homebrew"),
        "downloads",
        Whole,
        false,
        "Homebrew 可重新下载这里的安装包与源码归档。",
        "Homebrew can download these package and source archives again."
    ),
    rule!(
        "npm",
        JavaScript,
        "npm 内容缓存",
        "npm Content Cache",
        root(
            "npm_config_cache|NPM_CONFIG_CACHE",
            platform("home/.npm", "home/.npm", "cache/npm-cache")
        ),
        "_cacache",
        Whole,
        false,
        "npm 将包内容与索引存储在一起，下一次安装时会重新下载。",
        "npm can recreate its content-addressed package store and indexes."
    ),
    rule!(
        "pnpm",
        JavaScript,
        "pnpm 内容存储",
        "pnpm Content Store",
        root(
            "PNPM_HOME",
            platform("home/Library/pnpm", "data/pnpm", "cache/pnpm")
        ),
        "store",
        Versioned(&["v"]),
        true,
        Some("pnpm store prune"),
        "pnpm 项目通过硬链接引用共享内容库，请使用官方命令安全裁剪未引用包。",
        "Projects hardlink into this shared store. Use pnpm's official prune command to clean safely."
    ),
    // https://pip.pypa.io/en/stable/topics/caching/
    rule!(
        "pip",
        Python,
        "pip HTTP 缓存",
        "pip HTTP Cache",
        PIP,
        "http-v2",
        Hex(1),
        false,
        "pip 保存的网络响应，可以从 Python 包索引重新下载。",
        "pip can fetch these cached HTTP responses from Python indexes again."
    ),
    rule!(
        "pip",
        Python,
        "pip 旧版 HTTP 缓存",
        "pip Legacy HTTP Cache",
        PIP,
        "http",
        Hex(1),
        false,
        "旧版 pip 保存的 HTTP 响应，可在联网安装时重建。",
        "Legacy pip HTTP responses can be fetched on future installations."
    ),
    // https://docs.astral.sh/uv/concepts/cache/#cache-safety
    rule!(
        "uv",
        Python,
        "uv 包与索引缓存",
        "uv Package and Index Cache",
        UV,
        "",
        Versioned(&[
            "simple-v",
            "flat-index-v",
            "wheels-v",
            "archive-v",
            "sdists-v",
            "interpreter-v",
            "built-wheels-v"
        ]),
        true,
        Some("uv cache prune"),
        "uv 通过硬链接共享缓存分桶，请使用官方命令清理未被引用的旧缓存。",
        "uv hardlinks these shared cache buckets. Use uv cache prune to safely reclaim unused space."
    ),
    rule!(
        "Poetry",
        Python,
        "Poetry 仓库元数据",
        "Poetry Repository Metadata",
        root(
            "POETRY_CACHE_DIR",
            platform("cache/pypoetry", "cache/pypoetry", "cache/pypoetry/Cache")
        ),
        "cache/repositories",
        Folders,
        false,
        "Poetry 可从已配置的远端仓库重建索引元数据。",
        "Poetry refreshes index metadata from its configured package repositories."
    ),
    // https://go.dev/ref/mod#module-cache and https://go.dev/src/cmd/go/internal/cache/default.go
    rule!(
        "Go",
        Go,
        "Go 构建缓存",
        "Go Build Cache",
        root("GOCACHE", "cache/go-build"),
        "",
        Hex(2),
        false,
        "Go 按哈希分片存储的编译产物，下次构建时重建。",
        "Go regenerates these hash-sharded compiler outputs on a later build."
    ),
    rule!(
        "Go",
        Go,
        "Go 模块下载",
        "Go Module Downloads",
        root("GOMODCACHE|GOPATH", "home/go/pkg/mod"),
        "cache/download",
        Domain,
        false,
        "按模块域名统计代理下载。下次使用时可能需要联网。",
        "Module proxy downloads grouped by domain. Go may need network access to fetch them again."
    ),
    // https://ccache.dev/manual/latest.html#_cache_directory
    rule!(
        "ccache",
        Cpp,
        "ccache 编译缓存",
        "ccache Compiler Cache",
        root("CCACHE_DIR", "cache/ccache"),
        "",
        Hex(1),
        false,
        "ccache 的哈希分片保存编译结果，重新编译时重建。",
        "ccache regenerates its hash-sharded compiler outputs."
    ),
    // Xcode's Clang module cache also appears as a disjoint child of DerivedData.
    // The standard Clang override names a live cache, so custom directories are inspection-only.
    rule!(
        "Clang",
        Cpp,
        "Clang 模块缓存",
        "Clang Module Cache",
        root("CLANG_MODULE_CACHE_PATH", "cache/clang/ModuleCache"),
        "",
        Folders,
        true,
        "Clang 生成的预编译模块，可按目录查看占用。",
        "Inspect precompiled Clang modules by cache directory."
    ),
    #[cfg(target_os = "macos")]
    rule!(
        "Clang",
        Cpp,
        "Xcode Clang 模块缓存",
        "Xcode Clang Module Cache",
        root("", "home/Library/Developer/Xcode/DerivedData"),
        "ModuleCache.noindex",
        Folders,
        true,
        "Xcode 构建使用的预编译 Clang 模块，按缓存目录查看。",
        "Precompiled Clang modules used by Xcode. Inspect usage by cache directory."
    ),
    // Conan's primary store can contain local-only exports. Never clear its packages.
    // https://docs.conan.io/2/reference/config_files/global_conf.html
    rule!(
        "Conan",
        Cpp,
        "Conan 本地制品库",
        "Conan Local Package Store",
        root("CONAN_HOME", "home/.conan2"),
        "p",
        Folders,
        true,
        "Conan 本地库可含自行导出的包与构建目录，只提供占用明细。",
        "This local Conan store may contain exported packages and build trees. Inspect its usage by directory."
    ),
    // https://learn.microsoft.com/nuget/consume-packages/managing-the-global-packages-and-cache-folders
    rule!(
        "NuGet",
        DotNet,
        "NuGet HTTP 缓存",
        "NuGet HTTP Cache",
        root("NUGET_HTTP_CACHE_PATH", "data/NuGet/v3-cache"),
        "",
        Folders,
        true,
        Some("dotnet nuget locals http-cache --clear"),
        "NuGet 管理的 HTTP 缓存，建议使用官方命令清理。",
        "HTTP responses managed by NuGet. Use dotnet nuget locals http-cache --clear."
    ),
    // RubyGems' spec cache contains downloaded registry indexes, separate from GEM_HOME.
    rule!(
        "RubyGems",
        Ruby,
        "RubyGems 远端索引",
        "RubyGems Remote Index",
        root("GEM_SPEC_CACHE", "home/.gem/specs"),
        "",
        Domain,
        false,
        "RubyGems 从远端下载的包元数据，可以重新获取。",
        "RubyGems can fetch cached gem specification indexes from their remote sources."
    ),
    // https://getcomposer.org/doc/06-config.md#cache-files-dir
    rule!(
        "Composer",
        Php,
        "Composer 下载归档",
        "Composer Distribution Archives",
        root(
            "COMPOSER_CACHE_DIR",
            platform("cache/composer", "cache/composer", "cache/Composer")
        ),
        "files",
        Folders,
        false,
        "按发布者统计 Composer 下载的依赖归档。",
        "Composer can fetch these dependency archives again from their publishers."
    ),
    // https://github.com/dart-lang/pub/blob/master/doc/cache_layout.md
    rule!(
        "pub",
        Dart,
        "Dart 托管依赖",
        "Dart Hosted Packages",
        PUB,
        "hosted",
        Domain,
        true,
        Some("dart pub cache clean"),
        "Dart 和 Flutter 项目直接引用这里的已展开包，建议使用官方命令清理后重新获取。",
        "Dart and Flutter projects directly reference these unpacked packages. Use dart pub cache clean."
    ),
    // https://cabal.readthedocs.io/en/stable/config.html#repository-specification
    rule!(
        "Cabal",
        Haskell,
        "Cabal Hackage 索引",
        "Cabal Hackage Index",
        root("CABAL_DIR", "xdg/cabal"),
        "packages/hackage.haskell.org",
        NamedFiles(&["01-index.tar", "01-index.tar.gz", "01-index.cache"]),
        false,
        "来自 Hackage 的包索引，可以用 cabal update 重新下载。",
        "cabal update can download these Hackage indexes again."
    ),
    // https://github.com/hexpm/hex/blob/main/lib/hex/scm.ex
    rule!(
        "Hex",
        Beam,
        "Hex 发布包归档",
        "Hex Registry Archives",
        root("HEX_CACHE_HOME|HEX_HOME", "home/.hex"),
        "packages/hexpm",
        Files(&[".tar"]),
        false,
        "从公共 Hex 仓库下载的 Erlang 与 Elixir 包归档。",
        "Erlang and Elixir package archives downloaded from the public Hex registry."
    ),
    // https://ziglang.org/documentation/master/build.html#Inside-a-zig-cache-directory
    rule!(
        "Zig",
        Zig,
        "Zig 编译产物",
        "Zig Compiler Outputs",
        root("ZIG_GLOBAL_CACHE_DIR", "xdg/zig"),
        "o",
        Hex(32),
        false,
        "Zig 的按哈希存储的编译产物，可由后续构建重建。",
        "Zig regenerates these content-addressed compiler outputs on a later build."
    ),
    // https://github.com/r-lib/pkgcache/blob/main/R/metadata-cache.R
    rule!(
        "pkgcache",
        R,
        "R 软件包索引",
        "R Repository Metadata",
        root(
            "R_PKG_CACHE_DIR",
            platform(
                "cache/org.R-project.R/R/pkgcache",
                "cache/R/pkgcache",
                "cache/R/cache/R/pkgcache"
            )
        ),
        "_metadata",
        Whole,
        false,
        "pak 与 pkgcache 下载的 CRAN 类仓库索引，可重新获取。",
        "pak and pkgcache can refresh this metadata from CRAN-like repositories."
    ),
];
