//! PlumeVR lobby presentation for ALVR v20.14.1. No protocol or device I/O.

/// Android Bitmap.getPixels supplies straight-alpha ARGB integers.
pub fn write_rgba(dst: &mut [u8], pixels: &[i32]) {
    debug_assert_eq!(dst.len(), pixels.len() * 4);
    for (out, &argb) in dst.chunks_exact_mut(4).zip(pixels) {
        out.copy_from_slice(&argb.rotate_left(8).to_be_bytes());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    En,
    Zh,
    Ja,
}

impl Language {
    pub fn primary(tag: &str) -> Self {
        let primary = tag.split(['-', '_']).next().unwrap_or_default();
        if primary.eq_ignore_ascii_case("zh") {
            Self::Zh
        } else if primary.eq_ignore_ascii_case("ja") {
            Self::Ja
        } else {
            Self::En
        }
    }

    pub fn labels(self) -> [&'static str; 2] {
        match self {
            Self::En => ["Hostname", "IP address"],
            Self::Zh => ["主机名", "IP 地址"],
            Self::Ja => ["ホスト名", "IP アドレス"],
        }
    }

    // Each line is measured separately on the device. Keep the action names in
    // sync with the PC's Pair button. The final line is optional.
    pub fn lines(self, state: Status) -> [&'static str; 3] {
        use Status::*;
        match (state, self) {
            (Searching, Self::En) => [
                "Looking for your PC",
                "Open PlumeVR and start SteamVR on your PC.",
                "If the hostname matches, select Pair.",
            ],
            (Searching, Self::Zh) => [
                "正在查找电脑",
                "在电脑上打开 PlumeVR，启动 SteamVR。",
                "核对下方主机名，一致后点击“配对”。",
            ],
            (Searching, Self::Ja) => [
                "PC を検索中",
                "PC で PlumeVR と SteamVR を起動し、",
                "ホスト名を確認して「ペアリング」を選択します。",
            ],
            (Network, Self::En) => [
                "Network unavailable",
                "Check your Wi-Fi connection.",
                "Connect the headset and PC to the same LAN.",
            ],
            (Network, Self::Zh) => [
                "网络不可用",
                "请检查 Wi-Fi 连接，",
                "确保头显和电脑在同一局域网内。",
            ],
            (Network, Self::Ja) => [
                "ネットワークに接続できません",
                "Wi-Fi 接続を確認し、ヘッドセットと PC を",
                "同じ LAN に接続してください。",
            ],
            (Connected, Self::En) => ["Connected to your PC", "Please wait a moment.", ""],
            (Connected, Self::Zh) => ["已连接到电脑", "请稍候。", ""],
            (Connected, Self::Ja) => ["PC に接続しました", "しばらくお待ちください。", ""],
            (Local, Self::En) => [
                "Trying a local connection",
                "Looking for a local streamer.",
                "",
            ],
            (Local, Self::Zh) => ["正在尝试本地连接", "正在查找本地串流服务。", ""],
            (Local, Self::Ja) => [
                "ローカル接続を試行中",
                "ローカルの配信元を検索しています。",
                "",
            ],
            (Starting, Self::En) => [
                "Starting the stream",
                "Your VR session will begin shortly.",
                "",
            ],
            (Starting, Self::Zh) => ["正在启动串流", "即将进入 VR，请稍候。", ""],
            (Starting, Self::Ja) => ["配信を開始しています", "まもなく VR が始まります。", ""],
            (Restarting, Self::En) => [
                "Streamer restarting",
                "Waiting for your PC to reconnect.",
                "",
            ],
            (Restarting, Self::Zh) => ["串流服务正在重启", "正在等待电脑重新连接。", ""],
            (Restarting, Self::Ja) => ["配信元を再起動中", "PC の再接続を待っています。", ""],
            (Disconnected, Self::En) => [
                "PC disconnected",
                "Check that SteamVR is still running.",
                "",
            ],
            (Disconnected, Self::Zh) => ["与电脑的连接已断开", "请检查 SteamVR 是否仍在运行。", ""],
            (Disconnected, Self::Ja) => [
                "PC との接続が切れました",
                "SteamVR が起動中か確認してください。",
                "",
            ],
            (Timeout, Self::En) => [
                "Connection timed out",
                "Check your Wi-Fi and PC connection.",
                "",
            ],
            (Timeout, Self::Zh) => ["连接超时", "请检查 Wi-Fi 和电脑的网络连接。", ""],
            (Timeout, Self::Ja) => [
                "接続がタイムアウトしました",
                "Wi-Fi と PC の接続を確認してください。",
                "",
            ],
            (Unexpected, Self::En) => [
                "Unexpected response",
                "Check the streamer version on your PC.",
                "",
            ],
            (Unexpected, Self::Zh) => ["收到异常响应", "请检查电脑上的串流软件版本。", ""],
            (Unexpected, Self::Ja) => [
                "予期しない応答です",
                "PC の配信アプリのバージョンを確認してください。",
                "",
            ],
            (Error, Self::En) => [
                "Connection error",
                "Check PlumeVR on your PC for details.",
                "",
            ],
            (Error, Self::Zh) => ["连接出错", "请在电脑上查看 PlumeVR 的详细信息。", ""],
            (Error, Self::Ja) => [
                "接続エラー",
                "詳しくは PC の PlumeVR を確認してください。",
                "",
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Searching,
    Network,
    Connected,
    Local,
    Starting,
    Restarting,
    Disconnected,
    Timeout,
    Unexpected,
    Error,
}

impl Status {
    // The core exposes a String to both OpenXR and the C API. Match only its
    // status line, never a substring of a hostname or a nested error. Detailed
    // diagnostics stay in the original client log.
    fn parse(text: &str) -> Self {
        match text.lines().next().unwrap_or_default() {
            "Searching for streamer..." => Self::Searching,
            "Cannot connect to the streamer." => Self::Network,
            "Successful connection!" => Self::Connected,
            "Trying to connect to localhost..." => Self::Local,
            "The stream will begin soon" => Self::Starting,
            "The streamer is restarting" => Self::Restarting,
            "The streamer has disconnected." => Self::Disconnected,
            "Connection timeout." => Self::Timeout,
            "Unexpected packet" => Self::Unexpected,
            _ => Self::Error,
        }
    }

    pub fn is_warning(self) -> bool {
        matches!(
            self,
            Self::Network | Self::Timeout | Self::Disconnected | Self::Unexpected | Self::Error
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Notice<'a> {
    pub status: Status,
    pub version: &'a str,
    pub hostname: &'a str,
    pub ip: &'a str,
}

impl<'a> Notice<'a> {
    pub fn parse(raw: &'a str) -> Self {
        let invalid = Self {
            status: Status::Error,
            version: "ALVR",
            hostname: "-",
            ip: "-",
        };
        let Some((header, body)) = raw.split_once("\n\n") else {
            return invalid;
        };
        let mut lines = header.lines();
        let version = lines.next().unwrap_or_default();
        // The standalone APK builder brands the same core envelope after the
        // optional overlays run. Keep one product name and the protocol version.
        let version = version
            .strip_prefix("PlumeVR (")
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(version);
        let Some(hostname) = lines.next().and_then(|s| s.strip_prefix("hostname: ")) else {
            return invalid;
        };
        let Some(ip) = lines.next().and_then(|s| s.strip_prefix("IP: ")) else {
            return invalid;
        };

        // Stock Android generates dddd.client and an IPv4 address. Never
        // display an ambiguous, truncated or reordered identifier for pairing.
        if lines.next().is_some()
            || !version.starts_with("ALVR v")
            || version.len() > 28
            || !version.bytes().all(|c| c.is_ascii_graphic() || c == b' ')
            || hostname.is_empty()
            || hostname.len() > 24
            || !hostname
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            || ip.parse::<std::net::Ipv4Addr>().is_err()
        {
            return invalid;
        }
        Self {
            status: Status::parse(body),
            version,
            hostname,
            ip,
        }
    }

    // For a failed Android graphics call use the existing Latin font. Keep
    // lines short because upstream's fallback does not constrain line width.
    pub fn fallback(&self) -> String {
        let [heading, _, _] = Language::En.lines(self.status);
        let action = if self.status == Status::Searching {
            "Start SteamVR on your PC.\nOpen PlumeVR and select Pair\nif the hostname matches."
        } else if self.status.is_warning() {
            "Check PlumeVR on your PC."
        } else {
            "Please wait..."
        };
        format!(
            "PlumeVR\n{}\n\n{heading}\n{action}\n\nHostname\n{}\nIP   {}",
            self.version, self.hostname, self.ip
        )
    }
}

#[derive(Default)]
pub struct Hud {
    message: String,
    dirty: bool,
    stopped: bool,
}

impl Hud {
    pub fn ready(&mut self) {
        // A new session owns a new texture. This also refreshes the language
        // when the user comes back from system settings.
        self.dirty = true;
    }

    pub fn queue(&mut self, message: String) {
        if self.stopped || message != self.message {
            self.stopped = false;
            self.message = message;
            self.dirty = true;
        }
    }

    pub fn stopped(&mut self) {
        self.stopped = true;
        self.dirty = true;
    }

    pub fn take(&mut self, streaming: bool) -> Option<Notice<'_>> {
        if streaming || !self.dirty || self.message.is_empty() {
            return None;
        }
        self.dirty = false;
        let mut notice = Notice::parse(&self.message);
        // A pause or decoder failure can stop streaming without an explicit
        // disconnect notice. Never leave "Starting" on screen in that case.
        if self.stopped && matches!(notice.status, Status::Connected | Status::Starting) {
            notice.status = Status::Disconnected;
        }
        Some(notice)
    }
}
