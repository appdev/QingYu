# GitHub 同步：注册 GitHub App

配合 [sync.md](sync.md) 第 2.2 节。

GitHub 同步用它来实现「登录 GitHub」：用户在浏览器里确认一次，只授权自己选的仓库。我们**不需要服务器**，也**不需要任何密钥**。

### 步骤

1. 打开 GitHub → 右上角头像 → **Settings** → 左栏最下面 **Developer settings** → **GitHub Apps** → **New GitHub App**。
   - 想让 App 挂在组织名下，就从组织的 Settings 进入；挂在个人账号下也可以，用户看到的发布者名字不同而已。
2. 按下表填写。表里没提到的项保持默认。

| 字段 | 填什么 | 说明 |
|---|---|---|
| GitHub App name | `Quiet.md` | 全 GitHub 唯一，被占用就用 `Quiet.md Sync`。这个名字会出现在用户的授权页上 |
| Description | `Sync your Quiet notes with a GitHub repository.` | 授权页上显示 |
| Homepage URL | 官网地址 | 必填 |
| **Callback URL** | **留空** | 我们用设备码登录，不走浏览器回调 |
| Expire user authorization tokens | **勾选**（默认已勾） | token 8 小时过期，应用用 refresh token 自动续期 |
| Request user authorization (OAuth) during installation | 不勾 | |
| **Enable Device Flow** | **勾选** | 「登录 GitHub」靠的就是它 |
| Setup URL / Redirect on update | 留空 | |
| **Webhook → Active** | **取消勾选** | 我们没有服务器接收事件 |
| Webhook URL / secret | 留空 | 取消 Active 以后就不要求填了 |

3. **Permissions → Repository permissions**，只开这两项：

| 权限 | 级别 | 用途 |
|---|---|---|
| **Contents** | **Read and write** | 读写仓库里的文件、建提交、更新分支 |
| Metadata | Read-only | GitHub 强制要求，选了 Contents 会自动带上 |

   - **Administration 先不开**。开了它才能替用户新建仓库，但会让授权页上多一行"管理仓库"，看着吓人。第一期新建仓库走网页（下面"实测"里有一项专门确认这条路顺不顺）。
   - Account permissions、Organization permissions **全部不开**。提交作者用 GitHub 账号默认的 noreply 邮箱，不用读邮箱权限。
4. **Subscribe to events**：全部不勾。
5. **Where can this GitHub App be installed?** 选 **Any account**，否则只有你自己能用。
6. 点 **Create GitHub App**。

### 创建以后

- 页面顶部的 **App ID**（一串数字）、**Client ID**（以 `Iv` 开头），以及浏览器地址栏里 App 的网址名（`github.com/apps/<这一段>`），**这三项都发给同步会话**。它们都是公开信息，会写进代码里的常量（GitHub 后端模块，1e 实现时建）。
- 页面下方有 **Generate a new client secret** 和 **Generate a private key**：**都不要点**。设备码登录用不到，生成了反而多一份要保管的密钥。万一点了，删掉即可，不要发给任何人，也不要放进仓库。
- 可选：上传应用图标（Display information → Upload a logo），授权页上会显示。

### 顺便实测一下新建仓库这条路

注册完以后，用你自己的账号走一遍下面的流程，告诉同步会话哪一步别扭：

1. 打开 `https://github.com/new?name=quiet-notes&visibility=private`，点 **Create repository**。
2. 打开 `https://github.com/apps/<App 网址名>/installations/new`，选自己的账号，**Only select repositories** 选 `quiet-notes`，点 **Install**。

这就是用户第一次开 GitHub 同步时要在网页上点的两下。如果觉得太绕，备选方案是给 App 开 Administration 权限，让应用直接建仓库，代价是授权页多一行权限。
