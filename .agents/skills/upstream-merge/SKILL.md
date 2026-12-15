---
name: upstream-merge
metadata:
  internal: true
description: >-
  Upstream merge runbook for quiet-md (QingYu / 轻羽 fork). Use when checking
  origin/main updates, classifying upstream commits, selectively 3-way merging
  changes across the fdl_document / fdl_core crate split, preserving QingYu
  customizations (QingYu Cloud, mobile UI, standalone Markdown windows, branding),
  and verifying the workspace build.
---

# Upstream Merge Skill（quiet-md → 轻羽分支合并规范）

本 Skill 用于指导在 `quiet-md`（轻羽 / QingYu 分支）中检查、分类并选择性合并上游 `origin/main` 的更新。

---

## 一、三类更新分类规则

拉取上游（`git fetch origin`）后，按以下三类对 `HEAD..origin/main` 的提交进行分类：

### 1. 可直接自动合并（Auto-merge）

无需逐条请示，可直接按提交时间顺序 3-way 合并：

- **编辑器核心与写作体验**：`src/editor/*`、`crates/core/src/editor/*`、文本输入/选区/折叠/大纲/查找替换/拼写检查/快捷键/评论交互/Emoji/文档信息。
- **文档模型、格式与导入导出**：DocxXML、Markdown 互转、粘贴解析（HTML/飞书/Word/WPS/表格/公式/图片）、Front Matter 属性、表格（DataTable）与反向引用。
- **跨平台渲染与稳定性修复**：GPUI 渲染/字体/IME/剪贴板/高分屏/内存/性能修复、不涉及页面交互重构的 Android/iOS 底层功能修复（如 Android 10 崩溃、GLES 回退、Path 对齐、iOS `UIEditMenuInteraction`、邮箱/数字键盘）。
- **多语言文案补齐**：`src/l10n/*.rs`（保留两边并按 key 去重）。

### 2. 需先向用户汇报并确认后再合并（Ask First）

先列出改动摘要、对本地功能的影响与冲突评估，等待用户确认后再决定是否合入：

- **移动端 UI / 交互 / 导航改动**：涉及 `src/phone.rs`、`src/sidebar.rs` 移动端抽屉、`src/settings.rs` 手机端布局、手势/底栏/FAB 的提交（本地已重构移动端交互与登录页）。
- **白板（Excalidraw）大规模功能更新**：改动面大，且同时跨越 `crates/document/src/board/`、`crates/core/src/board/` 与 `src/board/`。
- **非编辑器独立大功能**：如模板系统、个人资料与头像、图片与附件管理、只读 `.html` / Obsidian `.base`、多标签页、窗口/系统托盘行为变更等。
- **设计系统或共享控件破坏性改动**：`src/design/*` 的大面积重构。
- **上游同步体验 / 交互优化**：不直接合并 Quiet Cloud 代码，但可向用户汇报其中值得借鉴到轻羽云（`src/qingyu/`）的交互与性能优化思路。

### 3. 明确不需要合并（Skip / Never Merge）

以下内容始终跳过，不得合入：

- **Quiet Cloud 云同步、账号、E2EE 与自建同步服务**：
  - `cloud/`、`src/cloud/`、`crates/core/src/remote/cloud*`
  - Quiet Cloud 对象库版本历史与归因模块：`crates/core/src/history_ops.rs`、`crates/core/src/writers.rs`、相关 `folder_history` 入口
  - 本地统一使用 **轻羽云 + 自定义 S3**（`src/qingyu/`、`crates/core/src/remote/qingyu/`）。
- **MCP App / Agent 面板**：`src/agent_panel.rs` 以及各处 `BoardEvent::Ask`、`TableEvent::Ask` 等仅服务于 Agent 侧栏的代码。
- **移除独立 Markdown 窗口的提交**：保留本地 `alone` / `render_folder_files` / `src/local_files.rs` 独立窗口能力。
- **覆盖 `src/highlight.rs`**：本地将代码高亮统一委托给 `fdl_html::highlight`，不要用上游内联词法分析器覆盖。
- **品牌回退**：不要用 `Quiet` / `quiet` / `quietmd://` 覆盖本地 `轻羽` / `QingYu` / `qingyu` / `qingyumd://`（包括 `README*`、`shared-mock/guides/src/`、`crates/cli/src/help.rs`、`crates/core/src/app_url.rs`）。
- **构建产物与锁文件**：跳过 `Cargo.lock`（交由 Cargo 自动更新）和预构建的 `shared-mock/library/`、`shared-mock/library-zh/`、`shared-mock/library-zh-tw/`。

---

## 二、`crates/document`（`fdl_document`）专项处理规范

### 1. 为什么必须保留拆分（不要合并回 `crates/core`）

- 服务端仓库 `qingyu-server` 直接依赖 `fdl_html`，而 `fdl_html` 仅依赖轻量的 `fdl_document`。
- 若将 `crates/document` 还原进 `crates/core`，`fdl_html` 与 `qingyu-server` 会被迫引入整个 `fdl_core`（SQLite/`rusqlite`、本地库文件系统、同步引擎、HTTP/S3/加密等重依赖），严重影响服务端编译速度、体积与原生依赖。

### 2. 自动路径映射规则

上游所有文档模型、格式和白板核心文件仍在 `crates/core/src/` 下；本地已迁出至 `crates/document/src/`。
合并上游提交时，**凡 `crates/core/src/<rel>` 在本地不存在，但 `crates/document/src/<rel>` 存在，必须自动映射到 `crates/document/src/<rel>` 执行 3-way merge**。

当前位于 `crates/document/src/` 的模块清单：

- 顶层模块：`comments.rs`、`docxml.rs`、`emoji.rs`、`emoji.tsv`、`lang.rs`、`markdown.rs`、`model.rs`、`numbering.rs`、`palette.rs`、`paste.rs`、`props.rs`、`share_markdown.rs`、`share_theme.rs`、`table.rs`、`time.rs`、`whiteboard.rs`
- `board/` 子模块：`app_state.rs`、`binding.rs`、`bounds.rs`、`collision.rs`、`color.rs`、`consts.rs`、`deconstruct.rs`、`display.rs`、`elbow.rs`、`embeddable.rs`、`encode.rs`、`export_svg.rs`、`font_subset.rs`、`fractional_index.rs`、`freehand.rs`、`handles.rs`、`heading.rs`、`history.rs`、`image.rs`、`json.rs`、`library.rs`、`math.rs`、`mutate.rs`、`new_element.rs`、`random.rs`、`restore.rs`、`rough/`、`scene.rs`、`shape.rs`、`size_helpers.rs`、`sticky.rs`、`text.rs`、`text_measure.rs`、`text_wrapping.rs`、`types.rs`、`utils.rs`、`viewport.rs`

### 3. 混合模块的边界拆分原则

当上游修改或新增的模块同时包含「纯数据/渲染/序列化」与「依赖 `Store` 或 `board::actions` 的交互逻辑」时：

1. **纯数据/渲染/序列化** 放在 `crates/document/src/`（不引入 `Store`、`vfs`、`actions`）。
2. **依赖 `Store` 或 `actions` 的部分** 留在 `crates/core/src/`，并通过 `pub use fdl_document::...::*;` 重导出纯类型。
3. 若上游给 `Board` 等位于 `fdl_document` 的类型新增了依赖 `Store` 的方法（如 `svg_in`、`with_inline_files`、`file_json_in`），在 `crates/core/src/whiteboard.rs` 中通过扩展 Trait（`BoardStoreExt`）提供，并在调用处引入该 Trait。
4. `crates/core/src/board/mod.rs` 保留 `pub use fdl_document::board::{...}` 重导出，不要重复声明已迁出的 `pub mod`。

---

## 三、本地关键定制与常见冲突保护清单

解决冲突时务必核对以下本地实现，避免误删或回归：

1. **轻羽云 UI 与交互**：
   - 桌面端登录/账号/解锁保持弹窗形式，移动端保持页内跳转流（`src/qingyu/flow.rs`、`src/qingyu/ui.rs`、`src/qingyu/account.rs`）。
   - `Esc` 按顺序关闭最上层弹窗（`src/app.rs` `capture_key_down` + `TextFieldEvent::Cancel`）。
   - 轻羽云登录头像：`View::avatar_path` 在 `src/qingyu/runtime.rs` 本地缓存，通过 `crate::profile::set_account(...)` 同步到「你的资料」与评论卡片，并在 `src/qingyu/ui.rs` 与 `src/sidebar.rs` 展示。
2. **确认弹窗枚举区分**：`src/app.rs` 中同时存在 `Confirm::ClearHistory(String, String, u64)` 与 `Confirm::ClearLocalHistory(usize, u64)`，合并 `src/trash.rs` / `src/settings.rs` 时保持对应关系。
3. **输入框密码掩码**：`src/input.rs` 本地已有 `masked: bool` 及 `password()` / `password_visible()` / `toggle_password_visibility()`，合并上游 `TextField` 字段（如 `email`）时勿重复定义 `masked` 或限制密码字符集。
4. **URL Scheme**：`crates/core/src/app_url.rs` 保留 `qingyumd://` 与 `Target::QingYuLink { code }`；新增测试若断言 URL Scheme，改用 `fdl_core::app_url::SCHEME`。
5. **Vendored Zed 补丁号**：本地补丁占用 `0103–0106`、`0111–0112`，合入上游补丁（如 `0067`、`0117–0120`）时检查编号不冲突并同步整理 `vendor/PATCHES.md`。
6. **文档标题与本地偏好字段**：保留 `Preferences` 中本地新增字段（`share_picture_*`、`welcomed`、`comment_pane`、`line_height`、`para_gap`、`link_schemes`、`image_align`、`custom_colors` 等）。
7. **多语言文件（`src/l10n/*.rs`）**：冲突时保留两侧所有条目，按 `"key" =>` 去重。

---

## 四、标准合并流程

1. **拉取并分类**：
   ```sh
   git fetch origin
   git log --oneline --reverse <last-merged-or-merge-base>..origin/main
   ```
   按本文「一、三类更新分类规则」分组；有「Ask First」类改动时先向用户汇报并等待确认。

2. **按时间顺序执行 3-way Merge**：
   不要直接 `git apply`（行号偏移易失败），使用 Python 驱动 `git merge-file` 并内置 `crates/core/src/` → `crates/document/src/` 路径映射与跳过列表：
   ```python
   def map_local_path(p):
       if p.startswith("crates/core/src/") and not os.path.exists(p):
           cand = "crates/document/src/" + p[len("crates/core/src/"):]
           if os.path.exists(cand):
               return cand
       return p
   ```
   对每个提交的每个文件取 `git show <c>^:<old_p>` 为 base、`git show <c>:<path>` 为 theirs，调用 `git merge-file -L local -L <c>^ -L <c> <local_p> <base> <theirs>`。

3. **逐项清理冲突**：
   - `src/l10n/*.rs` 可先去标记并按 `"key" =>` 去重。
   - 检查 `grep -rl '<<<<<<<' crates/ src/ vendor/ packaging/ docs/ THIRD_PARTY.md` 确保零残留冲突标记。

4. **编译与测试验证**：
   - 运行 `cargo check --workspace --tests`（必须 0 错误，覆盖 `fdl_document`、`fdl_core`、`fdl_html`、`quiet_md`、`quiet_cli`、`quiet_web_server`）。
   - 按本次合并涉及的模块运行对应单元测试：
     ```sh
     cargo test --profile quick -p fdl_document
     cargo test --profile quick -p fdl_core --lib -- <relevant-tests>
     cargo test --profile quick --bin quiet_md qingyu
     ```
   - 严格遵守仓库 `AGENTS.md`：**不要运行 `rustfmt`**，**不要擅自创建 `git commit`**（除非用户明确要求）。
