# 同步设置：轻羽云与自定义 S3 并存、恢复密钥、手机端统一

起草：2026-12-10。涉及 `src/qingyu/`、`src/cloud/ui/page.rs`、`src/local_folders.rs`、`crates/core/src/remote/qingyu/`。

## 0. 目标

1. 「数据仓库密钥」和「同步开关」两个后端共用，轻羽云和自定义 S3 只有上半部分（账号或桶）不同。
2. 密钥输入正确一次后不再要求重新输入。原来的「重新输入」改成「导出恢复密钥」，新设备可以用恢复密钥代替密码解锁，也可以用它重设密码。
3. 切到自定义 S3 不再要求退出轻羽账号，只是停掉轻羽云的同步。反过来也一样。
4. 手机端去掉「绑定 / 解绑文件夹」这一套，和桌面一样同步当前笔记库。

## 1. 现状

| 项 | 现在的做法 | 位置 |
|---|---|---|
| 后端互斥 | 已登录轻羽时连 S3 报「请先退出轻羽账号或断开已有的 S3 连接」；两个 tab 互相挡（「请先在…退出 / 断开」） | `runtime.rs` `handle_connect_s3`；`ui.rs` `qingyu_tab_body`；`s3_form.rs` `custom_s3_page` |
| 凭据 | `SavedSecrets` 里 `tokens` 和 `s3` 实际上只存一个，`handle_logout` 把两个都清掉 | `runtime.rs` |
| 密钥缓存 | 解锁后把 32 字节数据密钥 Base64 存进 secrets 文件（0600），**只有一个槽**：`cached_key_repo` + `cached_key_b64` | `runtime.rs` `handle_unlock`、`check_store` |
| 「重新输入」 | 已解锁时仍显示，点了只是再解锁一次，没有实际作用 | `ui.rs` `qy_key_card` |
| 暂停 | 同步行上的「暂停 / 继续」按钮，写 `state.paused` | `ui.rs` `qy_folder_card`；`runtime.rs` `handle_pause` |
| 同步基线 | 每个文件夹一份 `Checkpoint`，记录所属 repository；repository 对不上就当作全新开始 | `sync.rs` `Checkpoint::load` |
| 桌面绑定 | `single_workspace()` 恒为 `true`，`ensure_workspace_bound` 自动同步当前笔记库；`qy_folder_card` 里「绑定此文件夹」的多文件夹分支已经走不到 | `local_folders.rs`、`runtime.rs`、`ui.rs` |
| 手机绑定 | 另有一套：`qy_mobile_update` 的 `auto_bind` 新建「轻羽笔记」并 `bind_folder`；同步行有「解绑」；侧栏菜单有「解绑轻羽云」；移除文件夹时调用 `unbind_folder` | `mobile.rs`、`ui.rs`、`local_folders.rs`、`runtime.rs` `handle_unbind` |

### 1.1 密钥是怎么用的

不是拿用户输入直接加密内容，而是信封式：

1. 第一次设置时随机生成 32 字节**数据密钥**，内容都用它加密。
2. 用户输入的密钥经 NFC 规范化，加 16 字节随机盐，跑 PBKDF2-SHA256（600 000 次），得到 KEK。
3. KEK 用 AES-256-GCM 包住数据密钥，写成仓库里的 `qingyu-key.json`（V2：`keyId = sha256(数据密钥)`、`kdf`、`nonce`、`wrapped`）。

所以只要拿到数据密钥，就能解开整个仓库，也能用新密码重新包一次，`keyId` 和已加密的内容都不变。恢复密钥就建立在这一点上。

## 2. 已定的决策

- 同一时间只有一个后端在同步（一个笔记库只对应一个远端），另一个保留登录态或配置，不同步。
- 开关关闭等于原来的暂停：连接和密钥都保留，只是不同步。
- 恢复密钥是**明文的数据密钥**加校验位，不再用密码加密，否则防不了「忘记密码」。它只在本机生成、显示，不上传任何服务器。
- 修改密码只是重新包装数据密钥，不重新加密内容。
- 手机和桌面走同一套同步逻辑，平台差异只留在布局上。

## 3. 设置 › 同步：页面结构

### 3.1 桌面

```
          [ 轻羽云 | 自定义 S3 服务器 ]                 ← Segmented，居中，不变

┌ 后端卡片 ─────────────────────────────────────┐
│ 轻羽云 tab：头像 · 名称 · 邮箱 · 套餐   [添加设备][激活码][刷新] │
│            轻羽云空间  80.5 MB / 9.31 GB  ▬▬▬▬               │
│            [清理未用资源]                                      │
│ S3 tab：   桶名 · 端点                          [断开连接]      │
└───────────────────────────────────────────────┘

同步                                                ← 分组标题（新）
┌───────────────────────────────────────────────┐
│ 同步到轻羽云 / 同步到自定义 S3            (●──)  │ ← Switch
│ 说明：开关状态 / 另一边正在同步                │
├───────────────────────────────────────────────┤
│ 数据仓库密钥                     [导出恢复密钥] │
│ 已解锁，本机不会再要求输入。                    │
├───────────────────────────────────────────────┤
│ QingYu                                [立即同步] │
│ /Users/…/QingYu                                │
│ 已同步 · 刚刚 · 上传 5                          │
└───────────────────────────────────────────────┘
（有冲突时，下方仍是「待处理冲突」分组，不变）

┌ 只在轻羽云 tab ──────────────────────────────────┐
│ 退出轻羽账号                           [退出登录] │
└───────────────────────────────────────────────┘
```

- 「同步」分组由一个共用函数渲染（取代现在的 `qy_key_card` + `qy_folder_card`），两个 tab 都调用。三行放在同一个 Card 里，用分隔线隔开，不再是三张卡片。
- 去掉「暂停 / 继续」按钮，由开关代替。S3 的「清理未用资源」移到 S3 后端卡片里，与轻羽云对称。
- 两个 tab 不再互相挡：轻羽云 tab 未登录时显示登录卡片；S3 tab 未配置时显示「配置自定义 S3」。**另一边是否在同步，与本 tab 能否操作无关。**
- 后端未连接（未登录、未配置）时不显示「同步」分组。

### 3.2 控件

尺寸取自 `design::geo()` 桌面档，手机档按触控档（按钮与开关的点击区至少 44）。

| 控件 | 位置 | 尺寸 | 点击效果 | 选中 / 状态效果 |
|---|---|---|---|---|
| 分段控件 | 页面顶部居中 | `seg_h`；两段等宽 | 切换 tab，不改变哪个后端在同步 | 选中段白底带 frame 阴影；未选中透明、`muted_foreground` 字 |
| 同步开关 `Switch` | 「同步」分组第一行右侧，垂直居中 | `switch_w` × 开关高；行高 `item_h` 48，左右内边距 `item_px` 16 | 关 → 开：本后端已是当前后端就直接恢复同步；另一后端正在同步时弹确认框（3.3）；关闭：等于暂停 | 开为 `primary` 底、滑块在右；关为 `input` 底；正在同步或 `busy` 时禁用（透明度 0.5），防止同步中途换后端 |
| 开关说明 | 第一行标题下方 | `text - 1`，`muted_foreground` | — | 开：「正在同步当前笔记库」；关且另一边在同步：「轻羽云正在同步。打开后将停止轻羽云同步。」；关：「已暂停，本机修改不会上传」 |
| 导出恢复密钥 | 密钥行右侧 | `Button::outline` Sm，高 `button_sm_h` 32，左右内边距 10 | 打开导出流程（5.2） | 仅在已解锁时显示；`busy` 时禁用 |
| 输入密钥 / 设置密钥 | 同上，未解锁时 | 同上 | 打开现有解锁页（`qy_flow_form`） | — |
| 使用恢复密钥 | 解锁页密码框下方，文字按钮 | `Button::ghost` Sm | 解锁页切到恢复密钥输入（5.3） | — |
| 立即同步 | 同步行右侧 | `Button::primary` Sm | 立即同步一次 | 正在同步时禁用，行内显示 14pt `Spinner`；开关关闭或未解锁时禁用 |
| 退出登录 | 页尾单独分组 | `Button::outline` Sm | 退出轻羽账号（3.4） | — |

### 3.3 切换后端的确认框

`Dialog`，宽 420，居中，带遮罩。

- 标题：「改为同步到自定义 S3？」（反向时为「改为同步到轻羽云？」）
- 说明：「轻羽云的同步会停止，账号保持登录。本机笔记不会被删除。」
- 按钮：「取消」（outline）、「改为同步到 S3」（primary）。Esc 和点遮罩都等于取消。

确认后：发送 `Cmd::Activate(Backend)`（4.2）。

### 3.4 退出与断开

- **退出轻羽账号**：只清轻羽的 `tokens`、`profile` 和轻羽仓库的密钥缓存。轻羽云正在同步时一并停止；S3 配置不受影响。
- **断开 S3**：只清 `s3` 配置和 S3 仓库的密钥缓存。S3 正在同步时一并停止；轻羽登录态不受影响。
- 退出或断开的正是当前同步后端时，**不会**自动切到另一边，开关都处于关闭，等用户自己打开。

### 3.5 手机

`page.rs` 手机分支改为和桌面一样：顶部也放两段分段控件（手机样式用 `design::mobile` 的分组），下面同样是后端分组、「同步」分组和退出分组。现在「已连接时只显示当前后端」的写法去掉。行高与按钮用手机档（按钮 44），说明文字不显示路径（沿用 `cfg!(mobile)` 的判断）。

## 4. 两个后端并存

### 4.1 存储

```rust
struct SavedState {
    backend: Backend,            // 含义改为「当前同步的后端」
    paused: bool,                // 开关关闭
    profile: Option<Profile>,    // 不变
    api_origin: String,          // 不变
    folder_*: …,                 // 不变
}

struct SavedSecrets {
    s3: Option<CustomS3Config>,  // 与 tokens 可同时存在
    tokens: Option<Tokens>,
    #[serde(default)]
    cached_keys: BTreeMap<String, String>,   // repository → 数据密钥 Base64
    // 旧字段：读入时迁移进 cached_keys，之后不再写
    #[serde(default)] cached_key_repo: Option<String>,
    #[serde(default)] cached_key_b64: Option<String>,
}
```

- 新字段都加 `#[serde(default)]`。旧版本读新文件时会忽略 `cached_keys`，最多要求再输一次密钥，不会丢数据，所以不需要动 `store::FORMAT`。
- `restore` 里那条「有 `s3` 就不能用官方会话」的判断去掉，改为两边各自校验。

### 4.2 运行时

| 命令 | 行为 |
|---|---|
| `ConnectS3(config)` | 去掉「已连接就拒绝」。验证连通和密钥状态后保存 `s3`；**不**改 `backend`。如果当前没有任何后端在同步，就直接设为 `CustomS3` 并开始同步（与现在首次配置的体验一致） |
| `Login` | 同理，保存 `tokens`；当前没有后端在同步时才设为 `Official` |
| `Activate(Backend)`（新增） | 正在同步时先等本轮结束；清 `pending_save_at`；`store`、`sync_key` 换成目标后端的（从 `cached_keys` 里按 repository 取）；`backend = 目标`，`paused = false`，保存；有密钥就立即同步，没有就进入「请先解锁」 |
| `Pause(bool)` | 不变，对应开关 |
| `Logout` / `DisconnectS3`（拆开） | 见 3.4 |

`View` 加 `active: Backend`、`s3_configured: bool`，UI 不再用 `v.bucket.is_some()` 判断「是不是 S3 模式」：

- 「本 tab 的后端是否在同步」= `active == 本 tab 的后端 && !paused`
- 轻羽账号卡片显示条件 = `profile.is_some()`；S3 卡片显示条件 = `s3_configured`

### 4.3 同步基线

`Checkpoint` 现在每个文件夹只有一份，repository 对不上就丢弃重来。来回切换时，每切一次都要从空基线做一次首次同步（两边合并，不删文件，但会多出冲突副本、多传数据）。

改为按 repository 分文件保存：`.qingyu/sync-<sha256(repository) 前 16 位>.json`（开发期改过位置，不迁移旧文件）。切回原来的后端时是增量同步。

## 5. 恢复密钥

### 5.1 格式

- 内容：数据密钥 32 字节 + 校验 3 字节（`sha256(数据密钥)` 前 3 字节），共 35 字节。
- 编码：Crockford Base32，56 个字符，每 4 个一组，用 `-` 连接，加版本前缀：

  ```
  QY1-7K3M-9P2X-…-W8RT        （共 14 组）
  ```

- 输入时忽略大小写、空格和 `-`，`O→0`、`I/L→1`（Crockford 的约定），先用校验位发现输错，再对照仓库的 `keyId` 确认是这个仓库的密钥。
- 编解码放在 `crates/core/src/remote/qingyu/crypto.rs`：`encode_recovery_key(&[u8; 32]) -> String`、`decode_recovery_key(&str) -> Result<[u8; 32], String>`。这份格式也要发给轻羽 App，让两边一致。

### 5.2 导出

入口：「同步」分组的密钥行 →「导出恢复密钥」。

1. **确认身份**：弹窗要求输入当前密钥，用 `unlock_*` 对仓库里的 `qingyu-key.json` 解一次，解出的 `keyId` 与本机缓存一致才继续。忘了密码的情况走 5.4。
2. **显示**：`Dialog` 宽 480：
   - 标题「恢复密钥」
   - 等宽字体显示 14 组，两行排开，可选中
   - 按钮：「复制」「存为文件…」（手机上只有「复制」）。二维码这一版不做：手机里没有能读它的扫码入口（Android 的扫码页只认登录链接，iOS 没有 App 内扫码），以后再加
   - 底部警示（`destructive` 色）：「有这串字符就能解开你的全部笔记。请离线保存，不要发给任何人。丢了无法找回。」
   - 「完成」关闭
3. **存为文件**：系统保存面板，默认文件名 `轻羽恢复密钥-<日期>.txt`。内容是恢复密钥、仓库说明（轻羽账号邮箱，或 S3 的桶和端点）和导出日期，不含其他凭据。
4. 「复制」写入剪贴板后 60 秒，如果剪贴板内容没变就清空。

### 5.3 用恢复密钥解锁

解锁页（`qy_flow_form`，欢迎页和设置页共用）密码框下方加文字按钮「使用恢复密钥」：

- 切换为恢复密钥输入框（等宽字体），再点一次「改用数据仓库密钥」切回。
- 提交：`decode_recovery_key` → 读 `qingyu-key.json` 的 `keyId` 对比 → 写进 `cached_keys`，后面和密码解锁一样。
- 解锁后显示一次提示卡：「已用恢复密钥解锁。要顺便设置新的数据仓库密钥吗？」，按钮「设置新密钥」和「以后再说」。

核心库新增：`unlock_with_recovery(store, raw) -> Result<SyncKey, String>`，只校验 `keyId`，不写任何东西。仓库还没有 `qingyu-key.json`（`KeyState::New`）时不提供这个入口。

### 5.4 修改 / 重设数据仓库密钥

入口：

- 已解锁：密钥行的「修改密钥」按钮（在「导出恢复密钥」左边），先验证旧密钥（与 5.2 第 1 步相同）。
- 忘记密码：用恢复密钥解锁后，在提示卡里选「设置新密钥」。

流程：

1. 输入新密钥两次。
2. `get_if_changed(KEY_FILE_PATH, None)` 拿到当前内容和 etag，确认其中的 `keyId` 与手上的数据密钥一致。
3. `wrap_v2_key(raw, repository, 新密钥)` → `put_if_match(KEY_FILE_PATH, body, etag)`。
4. 返回 `false`（别的设备同时改过）就重读一次：`keyId` 没变就提示「密钥刚在别的设备上改过，请用新的密钥」，不覆盖。
5. 存储不支持条件写入（`conditional_writes() == false`）时拒绝修改，提示原因。

核心库新增：`rewrap_password(store, &SyncKey, new_password) -> Result<(), String>`。

影响：数据密钥不变，所以已缓存密钥的设备照常同步；还没解锁过的设备要用新密钥。轻羽 App 读到的仍是 V2 格式，用新密钥即可打开。

### 5.5 主动提醒

- 新建仓库（`KeyState::New` 设置密钥成功）后，接着打开 5.2 第 2 步的弹窗（这时刚输过密钥，不必再验证），标题改为「保存你的恢复密钥」，「完成」改为「我已保存」。
- 本机记录 `recovery_saved: BTreeSet<后端前缀 + repository>`（存在 state 里）。已解锁但从没导出过的仓库，在密钥行说明里加一句「还没有保存恢复密钥」。

### 5.6 安全

- 恢复密钥只在本机内存里生成，不写日志，不上传，不进遥测。
- 弹窗关闭后清掉持有它的 `String`。
- 导出必须验证当前密钥（或刚刚设置），防止别人拿着已解锁的设备直接导出。
- 不经服务器在设备之间传递恢复密钥。

## 6. 手机端统一

删除：

- `mobile.rs` `qy_mobile_update` 里新建「轻羽笔记」并 `bind_folder` 的分支，以及 `TARGET_FILE` 标记文件的读写（`handle_bind` 里的 `#[cfg(mobile)]` 段）。
- `ui.rs` 同步行的「解绑」按钮。
- `local_folders.rs` 侧栏菜单的「解绑轻羽云」，`remove_folder` 里的 `unbind_folder`。
- `runtime.rs` 的 `Cmd::UnbindFolder` / `handle_unbind` / `unbind_folder`；如果再没有调用方，`Cmd::BindFolder` 和 `bind_folder` 也一起删，同时删掉 `qy_folder_card` 里走不到的「绑定此文件夹」分支（网页版的 `BindServer` 另外看，见第 9 节）。

保留：

- 首次登录、解锁后自动关掉解锁页并打开笔记库（`auto_bind` 留作「欢迎流程是否结束」的标记，可改名为 `finish_on_unlock`）。
- 绑定由 `ensure_workspace_bound` 负责，与桌面相同：当前笔记库就是同步的内容。

迁移：不需要单独处理。手机上 `single_workspace()` 一直是 `true`，`ensure_workspace_bound` 在启动、保存和定时同步时本来就会把绑定改回当前笔记库，和 `auto_bind` 绑上的「轻羽笔记」来回抢。去掉手机那一套以后只剩这一条路，结果和桌面一致。重命名笔记库时改为调用 `QingYu::set_workspace`，告诉同步线程新路径。

`docs/design/mobile-qingyu.md` §4.3、§6.3、§7 和「待确认事项」里关于「轻羽笔记」自动绑定的内容，改成引用本文。

## 7. 文案

新增（中 / 英，其他语言同步在 `src/l10n/`）：

| 中文 | English |
|---|---|
| 同步 | Sync |
| 同步到轻羽云 | Sync to QingYu Cloud |
| 同步到自定义 S3 | Sync to custom S3 |
| 正在同步当前笔记库 | Syncing this note library |
| 已暂停，本机修改不会上传 | Paused. Changes here won’t be uploaded. |
| 轻羽云正在同步。打开后将停止轻羽云同步。 | QingYu Cloud is syncing. Turning this on stops it. |
| 改为同步到自定义 S3？ | Sync to custom S3 instead? |
| 轻羽云的同步会停止，账号保持登录。本机笔记不会被删除。 | Syncing with QingYu Cloud stops; you stay signed in. No notes on this device are deleted. |
| 已解锁，本机不会再要求输入。 | Unlocked. You won’t be asked again on this device. |
| 导出恢复密钥 | Export Recovery Key |
| 恢复密钥 | Recovery Key |
| 保存你的恢复密钥 | Save Your Recovery Key |
| 有这串字符就能解开你的全部笔记。请离线保存，不要发给任何人。丢了无法找回。 | Anyone with this key can read all your notes. Keep it offline and share it with no one. It can’t be recovered if lost. |
| 使用恢复密钥 | Use Recovery Key |
| 恢复密钥不正确 | That recovery key isn’t right. |
| 这不是当前仓库的恢复密钥 | This recovery key belongs to a different vault. |
| 修改数据仓库密钥 | Change Vault Key |
| 密钥刚在别的设备上改过，请用新的密钥 | The vault key was just changed on another device. Use the new key. |
| 还没有保存恢复密钥 | Recovery key not saved yet |

删除：「重新输入」「解绑」「解绑轻羽云」「请先退出轻羽账号或断开已有的 S3 连接。」「请先在「自定义 S3 服务器」断开连接，再登录轻羽云。」「请先在「轻羽云」退出账号，再连接自定义 S3。」

## 8. 测试与验证

单元测试（`crates/core`）：

- 恢复密钥：编码 → 解码往返；大小写、空格、`-`、`O/I/L` 容错；改一个字符时校验失败。
- `unlock_with_recovery`：`keyId` 对得上时成功，换一个仓库时失败。
- `rewrap_password`：重包后旧密码失败、新密码成功、`keyId` 不变；用旧 etag 写时返回冲突；不支持条件写入时拒绝。
- `Checkpoint` 按 repository 分文件：A → B → A 时，A 的基线还在。

运行时测试（`runtime.rs` 的测试，存储用 `MemoryStore`）：

- 登录轻羽后连接 S3，`tokens` 和 `s3` 都在；`Activate` 来回切换后，两边的密钥缓存都在，不要求重新输入。
- 退出轻羽不影响 S3 配置，反之亦然。
- 旧格式 secrets（单槽缓存）读入后迁移到 `cached_keys`。

界面与真机：

- 组件库面板不需要新增组件（Switch、Dialog、Button 都已有）。
- `tools/harness` 截图：两个 tab × 已连接 / 未连接 × 开关开 / 关，浅色和深色。
- 手机（Android 真机、iOS 模拟器）：首次登录 → 解锁 → 自动进入笔记库并同步；已绑定「轻羽笔记」的旧安装升级后的表现；用恢复密钥解锁。
- 使用临时库（`QUIET_MD_HOME`），不碰默认库。

## 9. 分阶段

| 阶段 | 内容 | 能单独上线 |
|---|---|---|
| 1 | 设置页重排（共用「同步」分组、开关代替暂停、去掉「重新输入」）；按仓库缓存密钥 | 是 |
| 2 | 两个后端并存与切换（第 4 节），基线按仓库分文件 | 是 |
| 3 | 手机端去掉绑定（第 6 节） | 是，先在真机确认迁移 |
| 4 | 恢复密钥：导出、解锁、修改密钥（第 5 节）；同时把格式发给轻羽 App | 是 |

网页版（`server_library`）只用到共用的设置页渲染：阶段 1 跟着改；它的 `BindServer` 弹窗和服务器端绑定不在本次范围内，阶段 3 不动它。

## 10. 待确认

1. 手机上旧安装同步的是「轻羽笔记」时，升级后改为同步当前笔记库，需要真机确认云端内容落在哪里（见第 6 节）。
2. 轻羽 App 是否同时支持恢复密钥（5.1 的格式）。不支持时，桌面导出的恢复密钥只能在 Quiet 里用，重设后的密码 App 照样能用。
3. 导出时的身份确认，手机上是否接入系统生物识别代替输入密钥。
