//! Agent 面板: the Chinese key, then 繁體中文, 日本語, 한국어, Français, Español, العربية, Türkçe, Tiếng Việt
//! ("" where there is none yet: English shows). `python3 tools/l10n/keys.py --missing ja` lists what is left.
pub(super) const STRINGS: &[super::Row] = &[
    ("让 Agent 帮你安装", ["讓 Agent 幫您安裝", "エージェントにセットアップを任せる", "에이전트에게 설치 맡기기", "Laisser votre agent l’installer", "Deja que tu agente lo instale", "دع وكيلك يتولى الإعداد", "Kurulumu ajanınıza bırakın", "Để Agent cài đặt giúp bạn"]),
    ("推荐", ["推薦", "おすすめ", "추천", "Recommandé", "Recomendado", "موصى به", "Önerilen", "Khuyên dùng"]),
    ("已安装", ["已安裝", "インストール済み", "설치됨", "Installé", "Instalado", "مثبّت", "Kurulu", "Đã cài đặt"]),
    ("安装命令行工具", ["安裝命令列工具", "コマンドをインストール", "명령줄 도구 설치", "Installer la commande", "Instalar comando", "تثبيت أداة سطر الأوامر", "Komutu kur", "Cài đặt công cụ dòng lệnh"]),
    ("已安装到 ~/.local/bin", ["已安裝到 ~/.local/bin", "~/.local/bin にインストールしました", "~/.local/bin에 설치했습니다", "Installé dans ~/.local/bin", "Instalado en ~/.local/bin", "تم التثبيت في ~/.local/bin", "~/.local/bin içine kuruldu", "Đã cài đặt vào ~/.local/bin"]),
    ("装到 ~/.local/bin，不需要管理员密码", ["裝到 ~/.local/bin，不需要管理員密碼", "~/.local/bin に入ります。パスワードは不要です", "~/.local/bin에 설치되며 비밀번호가 필요 없습니다", "Va dans ~/.local/bin, sans mot de passe", "Va en ~/.local/bin, sin contraseña", "يُثبَّت في ~/.local/bin دون كلمة مرور", "~/.local/bin içine kurulur, parola gerekmez", "Cài vào ~/.local/bin, không cần mật khẩu quản trị viên"]),
    ("安装 Skill", ["安裝 Skill", "スキルをインストール", "Skill 설치", "Installer le skill", "Instalar el skill", "تثبيت Skill", "Skill'i kur", "Cài đặt Skill"]),
    ("或者把这句话发给你的 Agent。", ["或者把這句話傳給您的 Agent。", "またはこの文をエージェントに送ります。", "또는 이 문장을 에이전트에게 보내세요.", "Ou copiez ceci pour votre agent.", "O envía esta frase a tu agente.", "أو انسخ هذا لوكيلك.", "Ya da bunu ajanınıza gönderin.", "Hoặc gửi câu này cho Agent của bạn."]),
    ("安装失败", ["安裝失敗", "インストールに失敗しました", "설치 실패", "Échec de l’installation", "No se pudo instalar", "فشل التثبيت", "Kurulamadı", "Không thể cài đặt"]),
    ("打开文档时显示在", ["開啟文件時顯示在", "ドキュメントを開くときの表示先", "문서를 열 때 표시 위치", "Afficher les documents ouverts sur", "Mostrar los documentos abiertos en", "عرض المستندات المفتوحة على", "Açılan belgeleri göster", "Hiển thị tài liệu được mở trên"]),
    ("另一块屏幕", ["另一個螢幕", "別の画面", "다른 화면", "Un autre écran", "Otra pantalla", "شاشة أخرى", "Başka bir ekran", "Màn hình khác"]),
    ("当前屏幕", ["目前的螢幕", "この画面", "현재 화면", "Cet écran", "Esta pantalla", "هذه الشاشة", "Bu ekran", "Màn hình này"]),
    ("只在后台切换", ["只在背景切換", "バックグラウンドで切り替えのみ", "백그라운드에서만 전환", "Changer en arrière-plan", "Cambiar en segundo plano", "التبديل في الخلفية فقط", "Yalnızca arka planda değiştir", "Chỉ chuyển trong nền"]),

];
