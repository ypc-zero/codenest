//! 离线添加远端或编辑单一普通远端的地址。仅操作工作树共享的 config，
//! 不运行传输命令、不改动跟踪引用，也不替已有分支补全上游。

#[path = "git_add_remote/edit.rs"]
mod edit;
pub use edit::{apply_edit, preview_edit, EditPreview};

use super::{
    clone_source, clone_stage,
    config::{quote, ConfigFile, ConfigLock, Location, LOCKED},
    git_command, is_link, run, tracking,
    write::{checked_snapshot, WriteGuard},
    METADATA_LIMIT,
};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs,
    hash::{BuildHasher, Hash, Hasher, RandomState},
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
};

/// 版本只在当前应用进程有效，地址、配置来源和内容都不以可跨进程比对的摘要暴露。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
/// 只开放可直接用于配置节名、引用路径和命令参数的单级名称。
const NAME: &str =
    "请输入单级远端名称，可用中英文、数字、点号、下划线和横线。请避开保留名和连续点号。";
/// 地址检查不向调用方透传用户名、路径、凭据或解析器诊断。
const ADDRESS: &str = "请检查 HTTP、HTTPS 或 SSH 仓库地址，移除凭据、查询和片段。";
/// 同仓库回指、普通目录和失效路径都不适合作为本机远端，建议中不附带实际路径。
const LOCAL: &str = "请选择其他本机仓库的工作树根目录或裸仓库绝对目录，不能指向当前仓库。";
/// 已有配置会改变实际连接目标，不能让预览和将来的获取、推送指向不同仓库。
const REWRITE: &str = "Git 配置会重写此地址或启用其他配置，请核对后改用最终地址。";
/// 残缺配置、跟踪引用和远端组同样占用名称，不能只看可用远端列表。
const CONFLICT: &str = "名称与已有远端、远端组、跟踪引用或分支设置冲突，请核对配置或更换名称。";
/// 原工作树、提交、索引、引用或配置发生变化时，必须重新确认。
const CHANGED: &str = "工作树、引用或 Git 配置已变化，请刷新后重新预览远端操作。";
/// Git 读取失败时的固定提示，不输出配置值、目录或子进程错误。
const CONFIG: &str = "无法安全核对 Git 仓库和远端配置，请检查后重试。";
/// 只有原子替换成功、重新核对失败时才返回此警告，不能误导用户重复提交。
const WARNING: &str = "远端配置已写入，但无法确认实际生效结果，请刷新并核对配置，勿重复添加。";

/// 发送给工作台的全部确认信息。真实地址仅由调用方在确认时再次提供。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// 当前工作树的真实根目录，项目可以是其下的某个子目录。
    pub root: String,
    /// 已排除名称、配置和跟踪引用冲突的单级远端名。
    pub remote: String,
    /// 由克隆来源解析器生成的协议和主机摘要，本机目录完全隐藏。
    pub endpoint: String,
    /// 仅把远端分支映射到该名称下的同名跟踪引用。
    pub fetch_spec: String,
    /// 绑定原始输入、工作树、仓库配置和引用的进程内确认版本。
    pub token: String,
}

/// 单次调用借用的表单输入，不实现调试输出或序列化，也不随确认快照留存。
struct RemoteInput<'a> {
    /// 工作台当前选择的项目，用于每次复查原来的仓库归属。
    project: &'a Path,
    /// 由工作台状态查询生成的写入版本，兼容未诞生分支和分离 HEAD。
    expected: &'a str,
    /// 用户确认的远端短名，不做裁剪、大小写转换或自动改名。
    remote: &'a str,
    /// 用户提供的原始地址，仅供本机复核和写入公共配置。
    address: &'a str,
}

/// 只在配置事务中保留原文件及其版本，和写入后仍应保持不变的其余状态。
struct Snapshot {
    /// 用于原子安装时逐字比对的旧配置和文件身份。
    config: ConfigFile,
    /// 排除本次新增两项后的生效配置、引用和工作树版本，供读回时核对。
    context: u64,
    /// 只含脱敏信息的工作台预览。
    view: Preview,
}

/// 新增时可以注入命令级配置模拟新地址。编辑时旧地址仍在文件中，追加地址
/// 无法模拟移除旧地址的效果，因此对按地址匹配的条件包含直接停止操作。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase<'a> {
    /// 尚未创建远端，任何同名记录都应当拒绝。
    Original,
    /// 只为检测地址触发的条件包含，允许一条临时命令级地址。
    Simulated,
    /// 文件已经安装，必须精确读回一条本地地址和一条本地获取规则。
    Saved,
    /// 编辑前后均须匹配公共文件中唯一的地址和原来的获取规则。
    Edit {
        /// 预览和持锁复查时为原地址，安装后为新地址。
        address: &'a str,
        /// 经现有获取范围校验的原始映射，编辑前后都不变。
        fetch: &'a str,
    },
}

/// 读取公共配置时的工作树定位方式。把位置和解析方式都计入确认版本，
/// 另一个工作树在确认前搬家也会使之前的预览失效。
#[derive(Hash)]
enum Checkout {
    /// 当前项目、普通主工作树或关联工作树反向指针已经指明检出目录。
    Root(PathBuf),
    /// Git 自己识别出裸仓或显式设置的 core.worktree，不覆盖其判断。
    Native,
    /// 从关联工作树只能看到分离的管理目录，不能反查主工作树位置。
    Separate,
}

/// 沿用克隆目录对 Windows 设备名的检查。只放行确定的汉字和 ASCII 范围，
/// 排除点号占位、路径层级、全角变体、不可见字符、选项和 Git 特殊引用。
fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 255 {
        return Err(NAME.into());
    }
    let upper = name.to_ascii_uppercase();
    if clone_source::validate_folder(name).is_err()
        || name.starts_with(['-', '.'])
        || name.contains("..")
        || upper.ends_with(".LOCK")
        || !name.chars().any(char::is_alphanumeric)
        || clone_source::token_marker(&name.to_ascii_lowercase())
        || !name.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}')
        })
        || matches!(
            upper.as_str(),
            "HEAD"
                | "REFS"
                | "HEADS"
                | "TAGS"
                | "REMOTES"
                | "PUSHDEFAULT"
                | "DEFAULT"
                | "AUTO_MERGE"
                | "MERGE_AUTOSTASH"
        )
        || upper.ends_with("_HEAD")
    {
        return Err(NAME.into());
    }
    Ok(())
}

/// 名称大小写不同或已有多级远端占用同一首段时，后续跟踪引用会共用目录。
fn overlaps(name: &str, remote: &str) -> bool {
    name.split(['/', '\\'])
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case(remote))
}

/// 正向获取规则可能占用整个父引用，或通过星号把其他远端写进新命名空间。
/// 仅在固定前缀足以区分目标时放行通配映射，避免误把 team-2 当成 team。
fn occupies(destination: &str, namespace: &str) -> bool {
    let mut destination = destination.to_ascii_lowercase();
    // 获取目标也可简写为 remotes/名称/分支，比较前统一成完整引用名。
    if destination.starts_with("remotes/") {
        destination.insert_str(0, "refs/");
    }
    if let Some((prefix, _)) = destination.split_once('*') {
        return prefix.starts_with(namespace) || namespace.starts_with(prefix);
    }
    let path = format!("{destination}/");
    path.starts_with(namespace) || namespace.starts_with(&path)
}

/// 目录不存在才表示没有残余记录，链接、权限错误和其他异常都不能当成空目录。
fn children(directory: &Path) -> Result<Vec<PathBuf>, String> {
    match fs::symlink_metadata(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Ok(metadata) if metadata.is_dir() && !is_link(&metadata) => {}
        _ => return Err(CONFIG.into()),
    }
    let mut paths = fs::read_dir(directory)
        .map_err(|_| CONFIG)?
        .map(|entry| entry.map(|item| item.path()))
        .collect::<io::Result<Vec<_>>>()
        .map_err(|_| CONFIG)?;
    paths.sort();
    Ok(paths)
}

/// Git 解析配置的输出可能含凭据。只交给本模块在内存中核对，错误分支不使用原始诊断。
fn read(command: Command) -> Result<Vec<u8>, String> {
    checked_output(run(command, METADATA_LIMIT))
}

/// 配置文件查询与内存草稿解析共用输出上限，丢弃所有可能带地址的错误和警告。
fn checked_output(result: Result<super::GitOutput, String>) -> Result<Vec<u8>, String> {
    let result = result.map_err(|_| CONFIG)?;
    if !result.status.success() || !result.stderr.is_empty() || result.stdout.len() > METADATA_LIMIT
    {
        return Err(CONFIG.into());
    }
    Ok(result.stdout)
}

impl RemoteInput<'_> {
    /// 目标总是所选远端下的全部同名分支，不接受来自界面的自定义引用或规则。
    fn fetch_spec(&self) -> String {
        format!("+refs/heads/*:refs/remotes/{}/*", self.remote)
    }

    /// 使用 Git 的包含、条件包含和工作树作用域解析，保留配置来源、顺序、重复项和嵌入换行。
    /// 除本次写入的字段，其他生效配置在预览、持锁复查和读回时必须完全一致。
    fn settings(
        &self,
        checkout: &Checkout,
        admin: &Path,
        source: &clone_source::Source,
        phase: Phase<'_>,
    ) -> Result<u64, String> {
        // Git for Windows 按 UTF-8 字节限制显式 GIT_DIR，中文路径可能提前超限。
        // 在已核验的管理目录中使用相对路径，以该工作树的实际检出位置匹配条件配置。
        let mut command = git_command(admin);
        command.env("GIT_DIR", ".");
        if let Checkout::Root(root) = checkout {
            command.env("GIT_WORK_TREE", root);
        }
        command.args([
            "config",
            "--null",
            "--includes",
            "--show-scope",
            "--show-origin",
            "--list",
        ]);
        let rule = self.fetch_spec();
        let editing = matches!(phase, Phase::Edit { .. });
        if phase == Phase::Simulated {
            // 临时参数只传给这个离线子进程，不写文件，也不把地址放在命令行上。
            command
                .env("GIT_CONFIG_COUNT", "2")
                .env("GIT_CONFIG_KEY_0", format!("remote.{}.url", self.remote))
                .env("GIT_CONFIG_VALUE_0", self.address)
                .env("GIT_CONFIG_KEY_1", format!("remote.{}.fetch", self.remote))
                .env("GIT_CONFIG_VALUE_1", &rule);
        }
        let bytes = read(command)?;
        let mut fields = bytes.strip_suffix(&[0]).ok_or(CONFIG)?.split(|b| *b == 0);
        let mut version = VERSIONS.build_hasher();
        let namespace = format!("refs/remotes/{}/", self.remote.to_ascii_lowercase());
        let local = source
            .local
            .as_ref()
            .map(|_| source.address.replace('\\', "/"));
        let mut declared = BTreeSet::new();
        let mut merges = BTreeSet::new();
        let (mut url, mut fetch, mut conditional) = (false, false, false);
        while let Some(scope) = fields.next() {
            let origin = fields.next().ok_or(CONFIG)?;
            let item = fields.next().ok_or(CONFIG)?;
            let row = std::str::from_utf8(item).map_err(|_| CONFIG)?;
            let (key, value) = row.split_once('\n').unwrap_or((row, ""));
            if let Some(rest) = key.strip_prefix("remote.") {
                if let Some((name, field)) = rest.rsplit_once('.') {
                    if overlaps(name, self.remote) {
                        let (required_scope, address, mapping) = match phase {
                            Phase::Original => return Err(CONFLICT.into()),
                            Phase::Simulated => ("command", self.address, rule.as_str()),
                            Phase::Saved => ("local", self.address, rule.as_str()),
                            Phase::Edit { address, fetch } => ("local", address, fetch),
                        };
                        if scope != required_scope.as_bytes() || name != self.remote {
                            return Err(CONFLICT.into());
                        }
                        match field {
                            "url" if !url && value == address => url = true,
                            "fetch" if !fetch && value == mapping => fetch = true,
                            _ => return Err(CONFLICT.into()),
                        }
                        if editing {
                            // 只排除地址值。其来源、键名、顺序和映射仍参与安装后的比较。
                            (scope, origin, key, mapping).hash(&mut version);
                        }
                        continue;
                    }
                    if field == "fetch"
                        && value
                            .split_once(':')
                            .is_some_and(|(_, to)| !to.is_empty() && occupies(to, &namespace))
                    {
                        return Err(CONFLICT.into());
                    }
                } else if !editing && rest == "pushdefault" && overlaps(value, self.remote) {
                    return Err(CONFLICT.into());
                }
            } else if let Some(group) = key.strip_prefix("remotes.") {
                if overlaps(group, self.remote)
                    || value
                        .split_whitespace()
                        .any(|name| overlaps(name, self.remote))
                {
                    return Err(CONFLICT.into());
                }
            } else if let Some((branch, field)) =
                key.strip_prefix("branch.").and_then(|s| s.rsplit_once('.'))
            {
                // 已有远端允许被分支引用。完整分支配置仍进入版本，不允许趁编辑改绑上游。
                if !editing
                    && matches!(field, "remote" | "pushremote")
                    && overlaps(value, self.remote)
                {
                    return Err(CONFLICT.into());
                }
                if field == "remote" {
                    // 后一条空定义不能借用更早的非空值，避免放过残缺的分支绑定。
                    if value.is_empty() {
                        declared.remove(branch);
                    } else {
                        declared.insert(branch);
                    }
                } else if field == "merge" {
                    if occupies(value, &namespace) {
                        return Err(CONFLICT.into());
                    }
                    merges.insert(branch);
                }
            } else if key == "extensions.partialclone" && overlaps(value, self.remote) {
                return Err(CONFLICT.into());
            } else if key.starts_with("url.")
                && (key.ends_with(".insteadof") || key.ends_with(".pushinsteadof"))
                && (matches!(phase, Phase::Edit { address, .. } if address.starts_with(value))
                    || self.address.starts_with(value)
                    || source.address.starts_with(value)
                    || local.as_ref().is_some_and(|path| path.starts_with(value)))
            {
                return Err(REWRITE.into());
            }
            // 分离管理目录仍可在没有工作树位置条件时使用。无法确定是否会激活其他
            // 配置时停止预览，不以当前工作树的位置代替不可知的主工作树。
            if matches!(checkout, Checkout::Separate)
                && (key.starts_with("includeif.worktree:")
                    || key.starts_with("includeif.worktree/i:"))
            {
                return Err(CONFIG.into());
            }
            if editing
                && key
                    .strip_prefix("includeif.")
                    .and_then(|s| s.split_once(':'))
                    .is_some_and(|(kind, _)| kind.eq_ignore_ascii_case("hasconfig"))
            {
                return Err(REWRITE.into());
            }
            conditional |= key.starts_with("includeif.hasconfig:remote.*.url:");
            (scope, origin, item).hash(&mut version);
        }
        // 仅有 merge 的旧分支会回退到默认远端。无论分支是否已删除，都不能借新映射补全它。
        if !merges.is_subset(&declared) || (phase != Phase::Original && !(url && fetch)) {
            return Err(CONFLICT.into());
        }
        let version = version.finish();
        if conditional
            && phase == Phase::Original
            && self
                .settings(checkout, admin, source, Phase::Simulated)
                .map_err(|_| REWRITE)?
                != version
        {
            return Err(REWRITE.into());
        }
        Ok(version)
    }

    /// 为当前管理目录指定正确的检出位置。切换 GIT_DIR 并不会让 Git 自动识别
    /// 关联工作树的检出目录，误用发起预览的工作树会漏掉另一棵树独有的同名配置。
    fn checkout(location: &Location, admin: &Path) -> Result<Checkout, String> {
        if admin == location.git_dir {
            return Ok(Checkout::Root(location.root.clone()));
        }
        // 从管理目录运行时，只有默认将此目录当作工作树根才输出空行。
        // 显式 core.worktree 和裸仓交给 Git 自行处理，不覆盖它们的设置。
        let mut locate = git_command(admin);
        locate
            .env("GIT_DIR", ".")
            .args(["rev-parse", "--show-cdup"]);
        if read(locate)? != b"\n" {
            return Ok(Checkout::Native);
        }
        if admin == location.common {
            // 主工作树在普通 .git 的上一级。分离的管理目录没有可反推的默认根。
            if !admin.ends_with(".git") {
                return Ok(Checkout::Separate);
            }
            return Ok(Checkout::Root(admin.parent().ok_or(CONFIG)?.to_owned()));
        }
        location
            .linked_checkout(admin)
            .map(Checkout::Root)
            .map_err(|_| CONFIG.into())
    }

    /// 关联工作树可有各自的配置或条件包含。只在公共 Git 管理目录内枚举其专属目录，
    /// 逐个核对生效设置，避免新增公共远端遮盖另一棵工作树中已有的同名远端。
    fn check_settings(
        &self,
        location: &Location,
        source: &clone_source::Source,
        phase: Phase<'_>,
        version: &mut impl Hasher,
    ) -> Result<(), String> {
        let mut admins = children(&location.common.join("worktrees"))?;
        admins.push(location.common.clone());
        if !admins.contains(&location.git_dir) {
            return Err(CHANGED.into());
        }
        for admin in admins {
            let entry = fs::symlink_metadata(&admin).map_err(|_| CONFIG)?;
            if !entry.is_dir() || is_link(&entry) {
                return Err(CONFIG.into());
            }
            let checkout = Self::checkout(location, &admin)?;
            admin.hash(version);
            checkout.hash(version);
            self.settings(&checkout, &admin, source, phase)?
                .hash(version);
        }
        Ok(())
    }

    /// 同时处理已打包的引用、符号别名及旧式远端文件。悬空的远端 HEAD 不会出现在
    /// for-each-ref 中，因此还要检查磁盘上的首层目录项，不跟随链接或读取旧地址。
    fn check_refs(
        &self,
        location: &Location,
        phase: Phase<'_>,
        version: &mut impl Hasher,
    ) -> Result<(), String> {
        let editing = matches!(phase, Phase::Edit { .. });
        for directory in ["refs/remotes", "remotes", "branches"] {
            for path in children(&location.common.join(directory))? {
                let name = path.file_name().and_then(|s| s.to_str()).ok_or(CONFIG)?;
                // 编辑时保留已有跟踪目录和别名，仍拒绝旧式远端文件和同名锁。
                if ((directory != "refs/remotes" || !editing)
                    && name.eq_ignore_ascii_case(self.remote))
                    || name
                        .strip_suffix(".lock")
                        .is_some_and(|n| n.eq_ignore_ascii_case(self.remote))
                {
                    return Err(CONFLICT.into());
                }
            }
        }
        let refs = tracking::query(
            &location.root,
            &[
                "for-each-ref",
                "--sort=refname",
                "--format=%(refname)%00%(objectname)%00%(symref)%00%(upstream)",
            ],
        )
        .map_err(|_| CONFIG)?
        .ok_or(CONFIG)?;
        // 编辑不会占用新的引用前缀，但仍绑定全部引用、符号别名和实际解析的上游。
        refs.hash(version);
        if editing {
            return Ok(());
        }
        let namespace = format!("refs/remotes/{}/", self.remote.to_ascii_lowercase());
        for row in std::str::from_utf8(&refs).map_err(|_| CONFIG)?.lines() {
            let mut fields = row.split('\0');
            let name = fields.next().ok_or(CONFIG)?;
            let alias = fields.nth(1).ok_or(CONFIG)?;
            let upstream = fields.next().ok_or(CONFIG)?;
            if [name, alias, upstream]
                .iter()
                .any(|s| !s.is_empty() && occupies(s, &namespace))
            {
                return Err(CONFLICT.into());
            }
        }
        Ok(())
    }

    /// 只读核实本机来源是另一个完整仓库的根目录。关联工作树或管理目录别名也不能回指自身。
    fn check_local(
        &self,
        location: &Location,
        local: &Path,
        version: &mut impl Hasher,
    ) -> Result<(), String> {
        let source = super::clone::local_identity(local).map_err(|_| LOCAL)?;
        if source.common_id == clone_stage::identity(&location.common).map_err(|_| CONFIG)? {
            return Err(LOCAL.into());
        }
        source.hash(version);
        let key = |path: &Path| {
            if cfg!(windows) {
                PathBuf::from(path.to_string_lossy().replace('/', "\\").to_lowercase())
            } else {
                path.to_owned()
            }
        };
        let local = key(local);
        let worktrees = tracking::query(&location.root, &["worktree", "list", "--porcelain", "-z"])
            .map_err(|_| CONFIG)?
            .ok_or(CONFIG)?;
        if local == key(&location.root)
            || local.starts_with(key(&location.common))
            || std::str::from_utf8(&worktrees)
                .map_err(|_| CONFIG)?
                .split('\0')
                .filter_map(|entry| entry.strip_prefix("worktree "))
                .any(|root| local == key(Path::new(root)))
        {
            return Err(LOCAL.into());
        }
        worktrees.hash(version);
        Ok(())
    }

    /// 每次从原项目重新定位，拒绝工作树入口被换成链接或回退到父仓库的情况。
    fn locate(&self) -> Result<Location, String> {
        let location = Location::discover(self.project).map_err(|_| CHANGED)?;
        if is_link(&fs::symlink_metadata(location.root.join(".git")).map_err(|_| CHANGED)?) {
            return Err(CHANGED.into());
        }
        Ok(location)
    }

    /// 按公共目录取得应用级互斥，并尊重其他 Git 客户端已有的锁，包括悬空链接。
    fn begin(&self) -> Result<(Location, WriteGuard), String> {
        validate_name(self.remote)?;
        let location = self.locate()?;
        let guard = WriteGuard::repository(&location.common)
            .map_err(|_| "此仓库正在执行其他 Git 写入或无法锁定，请稍后刷新再试。")?;
        match fs::symlink_metadata(location.common.join("config.lock")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((location, guard)),
            _ => Err(LOCKED.into()),
        }
    }

    /// 两次提交前检查和安装后检查共用相同的状态范围。地址按原始字节参与版本，
    /// 因此即使是同主机的另一条路径、或指向同一目录的不同写法，也必须再次预览。
    fn context(&self, location: &Location, phase: Phase<'_>) -> Result<(u64, String), String> {
        if self.address.len() > super::PREVIEW_LIMIT {
            return Err(ADDRESS.into());
        }
        let source = clone_source::parse(self.address).map_err(|_| {
            if Path::new(self.address).is_absolute() {
                LOCAL
            } else {
                ADDRESS
            }
        })?;
        let mut version = VERSIONS.build_hasher();
        (
            self.project,
            self.expected,
            self.remote,
            self.address,
            location,
        )
            .hash(&mut version);
        if let Some(local) = &source.local {
            self.check_local(location, local, &mut version)?;
        }
        self.check_settings(location, &source, phase, &mut version)?;
        self.check_refs(location, phase, &mut version)?;
        let tree = checked_snapshot(self.project, self.expected).map_err(|_| CHANGED)?;
        if Path::new(&tree.root) != location.root {
            return Err(CHANGED.into());
        }
        Ok((version.finish(), source.endpoint))
    }

    /// 公共配置原文、文件身份和权限也参与确认，即便只是注释或同内容文件被替换都要刷新。
    fn snapshot(&self, location: &Location) -> Result<Snapshot, String> {
        let mut version = VERSIONS.build_hasher();
        let config = location.config(&mut version)?;
        config.writable()?;
        let (context, endpoint) = self.context(location, Phase::Original)?;
        context.hash(&mut version);
        let view = Preview {
            root: location.root.display().to_string(),
            remote: self.remote.to_owned(),
            endpoint,
            fetch_spec: self.fetch_spec(),
            token: format!("add-remote-{:016x}", version.finish()),
        };
        Ok(Snapshot {
            config,
            context,
            view,
        })
    }

    /// 先解析锁内的原件，再按字面值追加。核对所有直接定义，防止原文件末尾的
    /// 续行吞掉新节，或引号、反斜线和注释符被 Git 解析成用户没有确认的内容。
    fn prepare(
        &self,
        location: &Location,
        snapshot: &Snapshot,
    ) -> Result<(ConfigLock, Vec<u8>), String> {
        let lock = ConfigLock::create(location, &snapshot.config)?;
        let direct = || {
            lock.verify_owner()?;
            let mut command = git_command(&location.root);
            command.args(["config", "--file"]).arg(&lock.path).args([
                "--no-includes",
                "--null",
                "--list",
            ]);
            read(command)
        };
        let mut expected = direct()?;
        let rule = &snapshot.view.fetch_spec;
        let section = format!(
            "[remote \"{}\"]\n\turl = \"{}\"\n\tfetch = \"{}\"\n",
            quote(self.remote),
            quote(self.address),
            quote(rule)
        );
        let draft = lock.append(snapshot.config.bytes.clone(), &section)?;
        let pair = format!(
            "remote.{}.url\n{}\0remote.{}.fetch\n{rule}\0",
            self.remote, self.address, self.remote
        );
        expected.extend_from_slice(pair.as_bytes());
        if direct()? != expected {
            return Err(CONFIG.into());
        }
        Ok((lock, draft))
    }

    /// 在仍持有公共配置锁时从原项目复查。最后的文件身份、权限及草稿字节由原子事务核对。
    fn install(
        &self,
        location: &Location,
        snapshot: &Snapshot,
        lock: ConfigLock,
        draft: &[u8],
    ) -> Result<(), String> {
        if self.locate()? != *location || self.snapshot(location)?.view.token != snapshot.view.token
        {
            return Err(CHANGED.into());
        }
        lock.install(&snapshot.config, draft)
    }

    /// 安装后同时核对文件、实际生效配置、引用和 Git 展开的获取与推送地址。
    /// 这里只读本机结果，不调用远端助手，也不尝试恢复可能已被他人更新的旧文件。
    fn saved_warning(&self, location: &Location, context: u64, draft: &[u8]) -> Option<String> {
        if self.locate().as_ref().ok() != Some(location)
            || self
                .context(location, Phase::Saved)
                .map(|state| state.0)
                .ok()
                != Some(context)
            || !location
                .config(&mut VERSIONS.build_hasher())
                .is_ok_and(|file| file.bytes == draft)
        {
            return Some(WARNING.into());
        }
        (!self.matches_urls(location, self.address)).then(|| WARNING.into())
    }

    /// 使用 Git 自身对两个方向分别展开全部地址，多行、重写、诊断或读取失败都不能通过。
    fn matches_urls(&self, location: &Location, address: &str) -> bool {
        for args in [
            &["remote", "get-url", "--all", "--", self.remote][..],
            &["remote", "get-url", "--push", "--all", "--", self.remote][..],
        ] {
            if tracking::line(&location.root, args)
                .ok()
                .flatten()
                .as_deref()
                != Some(address)
            {
                return false;
            }
        }
        true
    }
}

/// 只读预览新远端，不创建配置锁、索引、跟踪引用或任何远端连接。
pub fn preview(
    project: &Path,
    expected: &str,
    remote: &str,
    address: &str,
) -> Result<Preview, String> {
    let input = RemoteInput {
        project,
        expected,
        remote,
        address,
    };
    let (location, _guard) = input.begin()?;
    Ok(input.snapshot(&location)?.view)
}

/// 只在已确认的工作树共享配置中原子追加新远端。安装前失败保留原件；
/// 安装后的读回异常仅返回固定警告，避免把已经写入的操作误报为失败。
pub fn apply(
    project: &Path,
    expected: &str,
    remote: &str,
    address: &str,
    token: &str,
) -> Result<Option<String>, String> {
    let input = RemoteInput {
        project,
        expected,
        remote,
        address,
    };
    let (location, _guard) = input.begin()?;
    let snapshot = input.snapshot(&location)?;
    if snapshot.view.token != token {
        return Err(CHANGED.into());
    }
    let (lock, draft) = input.prepare(&location, &snapshot)?;
    input.install(&location, &snapshot, lock, &draft)?;
    Ok(input.saved_warning(&location, snapshot.context, &draft))
}

#[cfg(test)]
#[path = "git_add_remote_tests.rs"]
mod tests;
