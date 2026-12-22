# 轻羽 Android · Google Play 提交清单

## 发布边界

|  | Google Play | 官网和 GitHub |
|---|---|---|
| applicationId | `com.qynotes.qingyu` | `com.s1dashu.quietmd` |
| 构建入口 | `packaging/android/apk.sh --play` | `packaging/android/apk.sh` |
| 云服务 | 登录、已有权益和同步，无激活码入口 | 保留激活码 |

两版可独立安装。本地目录和登录状态分开，换版前先导出笔记或确认同步完成，保留旧版直到核对完内容。两版都处理 `qingyumd://` 和 `quietmd://` 链接，并存时系统可能要求选择。Kotlin 类名和 JNI 保留原命名空间。

## 构建与留档

使用仓库 Android 工具链、已配置的上传密钥和 [Google bundletool](https://github.com/google/bundletool/releases)。将 `BUNDLETOOL_JAR` 指向已校验的 `bundletool-all-*.jar`。签名沿用环境变量或本机 `packaging/android/signing.local.properties`，不要提交私钥、口令或本地配置。

```sh
BUNDLETOOL_JAR=/path/to/bundletool-all-1.18.3.jar packaging/android/apk.sh --play
cd dist/google-play-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
shasum -a 256 -c SHA256SUMS
```

仅上传签名的 `QingYu-*-play.aab` 到版本轨道。将 `mapping.txt`、`native-debug-symbols.zip`、`quiet_md.dwp` 与该 AAB 和校验值一起私下留档。检查 App Bundle Explorer 是否已有混淆映射及原生符号，缺少时为同一个版本上传对应文件。不要把本地调试签名的 APK 发给用户。

首发前核对包名归属、上传证书、版本号和可用地区。建议为独立包启用 [Play App Signing](https://developer.android.com/studio/publish/app-signing)，由 Google 生成应用签名密钥，保管好现有上传密钥。后续版本必须提高 versionCode，当前按主版本 × 1000000 + 次版本 × 1000 + 补丁号计算，修改预发布后缀不会递增。仓库默认发布流程仍只分发原 APK。

## Console 填写顺序

1. 个人开发者账号下已创建免费应用「轻羽 QingYu · Markdown 笔记」，默认语言为简体中文，类别为效率应用，标签为笔记本。简体中文和英语（美国）商品详情均已保存，共用图标，各有一张置顶大图和四张手机截图。两张置顶大图已标注使用 AI 生成或编辑。提交前确认地区、商品详情和定价。先走内部测试。
2. 使用本次交付目录 `store/` 下的图标、中英文名称、短描述、完整描述、主图和对应语言的手机截图。发布说明单独填入版本页面。核对[商店元数据](https://support.google.com/googleplay/android-developer/answer/9859152)与[素材规格](https://support.google.com/googleplay/android-developer/answer/9866151)。
3. 核对独立隐私政策（[中文](https://qynotes.com/legal/privacy/) / [英文](https://qynotes.com/en/legal/privacy/)）、服务条款（[中文](https://qynotes.com/legal/terms/) / [英文](https://qynotes.com/en/legal/terms/)）及下方注销说明。用新包从登录、注册和「设置 → 网络与隐私」核对适用入口。未登录浏览器也应能直接阅读并发起邮件申请。用专用测试账号验证身份核验、数据清理及回复流程。退出登录或卸载不会注销账号。参见[账号删除要求](https://support.google.com/googleplay/android-developer/answer/13327111)。
4. 应用访问权限选择部分功能受限。提供长期可复用、无个人数据、无需一次性验证码的审核账号，确保已有云权益，提前初始化示例库。邮箱和密码填在 Console 专门字段，另附审核专用仓库密码，禁止使用个人凭据。若审核需要测试自定义 S3，提供独立测试桶和最小权限的测试凭据。按[审核访问要求](https://support.google.com/googleplay/android-developer/answer/15748846)用英文填写。
5. 复核数据安全、广告、广告 ID、目标受众和 IARC 内容分级。按真实功能回答公开链接、用户内容和联网功能。已声明无广告，目标受众为 13 岁及以上。首版仅使用已有云权益。按[付款政策](https://support.google.com/googleplay/android-developer/answer/10281818)检查应用内链接及后续跳转。
6. 在 Play 内测安装后验证冷启动、离线新建和重启恢复、文件导出、拒绝相机权限、登录与同步、已登录手机和平板均无激活码、隐私与注销流程。检查预发布报告和设备目录。当前账号的控制台要求[封闭测试](https://support.google.com/googleplay/android-developer/answer/14151465)至少 12 名测试者连续参与 14 天，再申请正式发布权限。

### 审核说明（英文草稿）

> Select “Continue without signing in” to write and search local notes. To test cloud features, choose “Sign in to QingYu Cloud” on the welcome screen or in Settings → Storage & Sync. Use the review credentials provided in App access. If prompted, enter the separate test vault password supplied in the instructions. Open the Welcome note to verify sync. QR sign-in is optional. Camera access is only needed for scanning a device code. To request account deletion, go to Settings → Network & Privacy → Delete account and follow the email instructions on the deletion page.

## Play Console 应用内容声明

2026 年 12 月 20 日核对 `com.qynotes.qingyu` 草稿。「应用内容」已处理 10 项，待处理 0 项，尚未送审。除隐私权政策、登录详细信息、广告、内容分级、目标受众群体和数据安全外，已声明非政府应用、无金融产品和服务、无健康相关功能、不使用广告 ID。已核对 0.2.6（2006）Play AAB 的清单、依赖、DEX 和原生库。更换 SDK 后重新检查广告 ID。

当前版本的 IARC 问卷报告存在用户互动，应用内举报与屏蔽选否。分级预览为美国适合所有人、欧洲 PEGI 3、德国 USK 16。

- 线上部署包 `fb0854a68d5f` 的源码树与 `qingyu-server` 提交 `9925c67` 一致。匿名读者可举报单篇测试分享，空理由被拦截，重复提交后作者端与生产库均只计 1 条。10 位不同举报人触发暂停公开、作者仍可访问、管理员下架、恢复和新一轮计数已在同版隔离库验证。未使用真实用户内容或批量生产账号。
- Android 通过系统打开分享链接。按[用户生成内容要求](https://support.google.com/googleplay/android-developer/answer/9876937)验证应用内举报内容、举报用户、读者主动屏蔽用户和发布前同意条款的流程，再按实际能力更新分级。后台下架不能代替读者屏蔽作者。
- 客户端中英文隐私政策已说明分享举报字段、审核用途及当前没有固定自动删除期限。官网原文未变。同版隔离测试中，注销举报人后仍有 2 条记录保留其账号 ID、去重键与补充说明。需按[账号删除要求](https://support.google.com/googleplay/android-developer/answer/13327111)核实必要留存依据、删除或匿名化及到期清理。若 Android 内新增举报流程，复核数据安全表中的收集类型与用途。
- 2026 年 12 月 21 日已在 Play 草稿保存隐私权政策、删除账号和单独删除数据三个网址，尚未送审。所有客户端共用 `src/urls.rs` 的 `legal_links`，简繁中文使用 `/legal/`，其余语言使用 `/en/legal/`。两组静态页面单独部署，保留官网原有页面和导航。旧包仍可经官网工单进入购买页面，送审前需重新构建并在登录前后核对跳转。
- 当前归档的 0.2.6 Play AAB（SHA-256 前缀 `3691d1bfd44a`）在中英文「设置 → 网络与隐私」点击左上角返回均有崩溃记录，见交付目录 `verification/settings-back.txt`。工作区回调已变化，仍需用重新构建的候选包回归。旧包的原生库 ELF 加载段对齐为 16 KB，尚无 16 KB 环境运行结论。
- 控制台另有[交易者身份声明](https://support.google.com/googleplay/android-developer/answer/17594752)提醒，账号页要求在 2027 年 2 月前完成。封闭测试进度 0/5，参与人数 0，申请正式版权限前需至少 12 人连续参与 14 天。

- 公开支持邮箱使用 `service@run.ci`，官网使用 <https://qynotes.com/>。审核人员的专用账号和仓库密码只填在应用访问权限中。
- [目标受众](https://support.google.com/googleplay/android-developer/answer/9285070)勾选 13–15 岁、16–17 岁、18 岁及以上。未选择 13 岁以下，未限定仅成人。隐私政策要求未满 14 岁者经监护人同意和指导注册。按分发地区核对儿童定义。
- [内容分级](https://support.google.com/googleplay/android-developer/answer/9859655)选其他应用（All other app types）。轻羽是笔记工具，内置内容不含暴力、性、粗俗语言、受管制物质、赌博或恐怖题材。无广告、应用内购买、随机付费物品、位置共享、约会和匿名聊天。
- 用户能主动分享文字、图片和附件，持链接者可读，允许导入时可以保存副本。若问能否交换用户内容，选是。应用没有社交信息流或任意网页浏览器。区分用户分享、网络图片和运营方提供的在线内容，按实际题目回答，不能将这些能力一概勾成无联网内容。

### 数据安全

按[数据安全定义](https://support.google.com/googleplay/android-developer/answer/10787469)申报收集数据。账号创建方式选用户名和密码，用户名为邮箱。扫码用于已有账号登录。删除账号使用 <https://qynotes.com/legal/delete-account/>，保留账号仅删除特定数据使用 <https://qynotes.com/legal/privacy/#rights>。用户也可单独删除笔记、取消公开分享并保留账号。不要声明 90 天自动删除全部数据，免费额度期限只控制云写入。

| 数据类型 | 收集 | 用户可选 | 仅临时处理 | 用途 |
|---|---|---|---|---|
| 个人信息 · 电子邮件地址、用户 ID | 是 | 是 | 否 | 账号管理、应用功能、防欺诈与安全 |
| 个人信息 · 姓名（显示名、分享署名） | 是 | 是 | 否 | 账号管理、应用功能 |
| 设备 ID 或其他 ID（同步设备标识、请求 IP） | 是 | 是 | 否 | 应用功能、账号管理、防欺诈与安全 |
| 应用活动 · 其他用户生成的内容（可读的分享正文） | 是 | 是 | 否 | 应用功能 |
| 照片与视频 · 照片、文件和文档（分享图片与附件） | 是 | 是 | 否 | 应用功能 |
| 应用活动 · 其他操作（登录、同步和分享操作记录） | 是 | 是 | 否 | 应用功能、防欺诈与安全 |

- 网络图片可能自动向第三方发送请求和 IP。「设备 ID 或其他 ID」按应用功能申报分享，未将 IP 用于限流视为推断位置。仅按指示处理的云存储和邮件服务商，以及用户明确发起且预期会传输的分享按豁免处理。送审前复核第三方实际用途。
- 官方轻羽云走 HTTPS。自定义 S3 和外部图片仍可使用 HTTP，当前未声明所有数据在传输中均加密。Google 预览会显示「数据不会加密」。公开副本和可见元数据单独申报，只有通信双方可读的密文按端到端加密豁免处理。
- 扫码画面在本机处理。桌面统计、官网访问统计和网页支付不直接计入 Android 版。没有证据表明 Android 客户端上传崩溃文件、读取广告 ID 或收集银行卡号。附件可包含多种格式，按实际支持的音视频上传场景补选相应类型。
- 核查入口包括 `src/qingyu/account.rs`、`src/qingyu/s3_form.rs`、`src/docshare/web.rs`、`crates/core/src/remote/qingyu/`、`src/usage.rs` 与 `src/logging.rs`。

### 注销和部分数据删除申请

[中文注销说明](https://qynotes.com/legal/delete-account/)和[英文注销说明](https://qynotes.com/en/legal/delete-account/)均可直接撰写邮件，或复制地址和正文手动发送。收件人为 `service@run.ci`。申请注销的主题为「注销轻羽账号」或 “Delete QingYu account”。

核对请求范围和账号归属。仅删除特定数据时保留账号，切勿执行注销。注销前提醒备份。无法使用注册邮箱的申请人需另行核实身份，切勿索取密码、验证码或仓库密钥。核实身份后 15 个工作日内处理并邮件回复。

管理员核对邮箱及账号 ID 后执行注销。工单关闭仅表示结束对话。删除接口返回成功可能只表示已受理，遇到存储授权尚未过期时，等待后台清理或使用重试。确认账号清理完成、旧会话失效、分享撤销、云数据及工单和回复清除后再认定办结。保留范围见隐私政策第 7 节。

构建目标和打包规范见 [目标 API](https://support.google.com/googleplay/android-developer/answer/11926878) 和 [16 KB 页面支持](https://developer.android.com/guide/practices/page-sizes)。静态对齐检查不能替代 16 KB 设备上的运行测试。
