use crate::storage;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Auto,
    Zh,
    Ja,
    En,
}

impl Language {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Zh, Self::Ja, Self::En];
    pub fn resolve(self) -> Self {
        if self != Self::Auto {
            return self;
        }
        // Windows UI language, independent of regional number/date formats.
        Self::from_langid(unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() })
    }
    fn from_langid(id: u16) -> Self {
        match id & 0x03ff {
            0x04 => Self::Zh,
            0x11 => Self::Ja,
            _ => Self::En,
        }
    }
    pub fn name(self, ui: Language) -> &'static str {
        match self {
            Self::Auto => ui.t(Key::AutoLang),
            Self::Zh => "简体中文",
            Self::Ja => "日本語",
            Self::En => "English",
        }
    }
    pub fn load(root: &Path) -> Self {
        storage::json(&root.join("plume-ui.json"))
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_value(s["language"].clone()).ok())
            .unwrap_or_default()
    }
    pub fn save(self, root: &Path) -> anyhow::Result<()> {
        storage::atomic(
            &root.join("plume-ui.json"),
            &serde_json::json!({"language":self}),
            true,
        )
    }
}

macro_rules! strings {
    ($($id:ident: $en:literal, $zh:literal, $ja:literal;)+) => {
        #[derive(Debug,Clone,Copy,PartialEq,Eq)]
        pub enum Key {$($id,)+}
        impl Language {
            pub fn t(self,key:Key)->&'static str{
                let i=match self{Self::Zh=>1,Self::Ja=>2,_=>0};
                match key {$(Key::$id=>[$en,$zh,$ja][i],)+}
            }
        }
        #[cfg(test)]
        #[test] fn every_label_has_three_translations(){
            $(for s in [$en,$zh,$ja]{assert!(!s.trim().is_empty());assert!(!s.contains('\0'));})+
        }
    }
}
strings! {
    Home:"Overview","概览","ホーム";
    Devices:"Headsets","头显","ヘッドセット";
    Quality:"Video","画面","映像";
    Stats:"Performance","性能","パフォーマンス";
    Settings:"Settings","设置","設定";
    Advanced:"Streaming options","串流选项","配信オプション";
    OptionsHint:"These options keep the video settings you chose.","这些选项不改变已选的画面参数。","選択した映像設定は変わりません。";
    SendMode:"UDP video delivery","UDP 视频发送","UDP 映像送信";
    UdpInfo:"Auto groups video packets on supported Windows systems. If you see stutters or packet loss, try sending them individually.","自动模式会在系统支持时成组发送视频包。遇到卡顿或丢包时，可以改为逐包发送进行对比。","自動モードでは対応環境で映像パケットをまとめて送信します。映像の乱れやパケットロスがある場合は個別送信を試してください。";
    Automatic:"Auto","自动","自動";
    Plain:"Individual","逐包发送","個別送信";
    DirectMode:"NVIDIA encoder input","NVIDIA 编码器输入","NVIDIA エンコーダー入力";
    DirectInfo:"Experimental. Try sharing the final texture with NVENC to save one copy. Only eligible H.264 and HEVC sessions can use it. Return to Standard if the image flickers or freezes.","实验功能。尝试让 NVENC 直接读取最终纹理，省去一次复制。仅部分 H.264 和 HEVC 会话适用。如果闪屏或画面冻结，请恢复标准模式。","試験機能です。NVENC が最終テクスチャを直接読み、コピーを 1 回省きます。一部の H.264 と HEVC 配信で利用できます。ちらつきや停止があれば標準に戻してください。";
    Standard:"Standard","标准","標準";
    Direct:"Try direct","尝试直传","直接入力を試す";
    DirectUsed:"NVENC direct","NVENC 直传","NVENC 直接";
    CopyUsed:"NVENC copy","NVENC 复制","NVENC コピー";
    PlainUsed:"UDP single","UDP 逐包","UDP 個別";
    GroupedUsed:"UDP grouped","UDP 成组","UDP 一括";
    OptionsLocked:"Exit SteamVR to change these options.","退出 SteamVR 后即可更改这些选项。","設定の変更には SteamVR を終了してください。";
    SetOption:"Use this option the next time you start SteamVR?","下次启动 SteamVR 时使用此选项吗？","次回の SteamVR 起動時からこの設定を使用しますか？";
    ReturnSettings:"Back to settings","返回设置","設定に戻る";
    AutoLang:"System","跟随系统","システム";
    Language:"Language","界面语言","表示言語";
    AutoHint:"System uses your Windows display language. Other languages fall back to English.","跟随 Windows 显示语言，未支持的语言默认使用英语。","Windows の表示言語に合わせます。未対応の言語では英語を使用します。";
    Refresh:"Refresh","刷新","更新";
    Done:"Done","完成","完了";
    Driver:"SteamVR driver","SteamVR 驱动","SteamVR ドライバー";
    Registered:"Registered","已注册","登録済み";
    NotRegistered:"Not registered","未注册","未登録";
    Register:"Register driver","注册驱动","ドライバーを登録";
    Remove:"Unregister","取消注册","登録を解除";
    Runtime:"SteamVR","SteamVR","SteamVR";
    Ready:"Ready","已就绪","準備完了";
    Offline:"Offline","未连接","オフライン";
    Online:"Connected","已连接","接続済み";
    Conflict:"Driver conflict","驱动冲突","ドライバーが競合";
    Missing:"Missing files","文件缺失","ファイル不足";
    Active:"Streaming","串流中","配信中";
    Idle:"Standby","待机","待機中";
    Working:"Working…","处理中…","処理中…";
    StartingHint:"Checking the driver and SteamVR.","正在检查驱动和 SteamVR。","ドライバーと SteamVR を確認しています。";
    Pairing:"Connecting","正在连接","接続中";
    Standby:"Ready when you are","随时可以出发","準備ができました";
    StartHint:"Start SteamVR, then open the headset app.","启动 SteamVR，然后打开头显里的串流应用。","SteamVR を起動し、ヘッドセットでアプリを開きます。";
    Launch:"Start SteamVR","启动 SteamVR","SteamVR を起動";
    Setup:"Set up PlumeVR","设置 PlumeVR","PlumeVR を設定";
    SetupHint:"Register the driver once before your first session.","首次使用前，需要向 SteamVR 注册驱动。","初回のみ SteamVR にドライバーを登録します。";
    Check:"Check setup","检查设置","設定を確認";
    MissingTitle:"Driver files missing","缺少驱动文件","ドライバーが見つかりません";
    MissingHint:"Extract the entire Windows package to one folder.","请将 Windows 压缩包完整解压到同一目录。","Windows 版のファイルを同じフォルダーに展開してください。";
    NoRuntimeTitle:"SteamVR not found","未检测到 SteamVR","SteamVR が見つかりません";
    NoRuntimeHint:"Install SteamVR in Steam and run it once.","请在 Steam 中安装并运行一次 SteamVR。","Steam で SteamVR をインストールし、一度起動してください。";
    ConflictTitle:"Check your VR drivers","检查已有的 VR 驱动","VR ドライバーを確認";
    ConflictHint:"Another driver is registered. Open Settings for details.","检测到其他同类驱动，请在设置中查看处理方法。","同種のドライバーが登録されています。設定を確認してください。";
    ConflictHelp:"Unregister the old ALVR driver in its own app first. PlumeVR leaves other drivers untouched.","请先在原应用里取消注册已有的 ALVR 驱动。PlumeVR 会保留其他驱动。","既存の ALVR ドライバーは元のアプリで登録を解除してください。";
    BusyTitle:"Waiting for the driver","等待驱动就绪","ドライバーを待機中";
    BusyHint:"If this persists, check SteamVR add-ons and restart SteamVR.","若持续等待，请检查 SteamVR 附加组件并重启 SteamVR。","応答がない場合は SteamVR のアドオンを確認し、再起動してください。";
    CloseFirst:"Exit SteamVR first","请先退出 SteamVR","先に SteamVR を終了";
    CloseHint:"Register or remove a driver only while SteamVR is closed.","退出 SteamVR 后，才能注册或移除驱动。","ドライバーの登録と解除は SteamVR 終了後に行えます。";
    PairTitle:"Connect your headset","连接你的头显","ヘッドセットを接続";
    PairHint:"Open the headset app on the same local network.","让头显和电脑连接同一局域网，然后打开头显应用。","同じ LAN 上のヘッドセットでアプリを開いてください。";
    FoundTitle:"Headset found","发现新头显","ヘッドセットを検出";
    FoundHint:"Check its hostname before allowing this device.","确认主机名后，再允许这台设备连接。","ホスト名を確認してから接続を許可してください。";
    IsLive:"You're streaming","正在串流","ストリーミング中";
    LiveHint:"You can close this panel. Streaming will continue.","现在可以关闭面板，串流会继续运行。","この画面を閉じても配信は続きます。";
    RestartTitle:"Restart to finish setup","重启后完成配置","再起動して設定を完了";
    RestartHint:"SteamVR needs to reload the headset configuration.","SteamVR 需要重新加载头显配置。","設定の反映には SteamVR の再起動が必要です。";
    ManualExit:"Exit SteamVR manually, then start it from PlumeVR.","请手动退出 SteamVR，再从 PlumeVR 启动。","SteamVR を手動で終了し、PlumeVR から起動してください。";
    Restart:"Restart SteamVR","重启 SteamVR","SteamVR を再起動";
    Stop:"Stop SteamVR","退出 SteamVR","SteamVR を終了";
    Metrics:"Live performance","实时性能","ライブデータ";
    Details:"View details","查看详情","詳細を表示";
    ClientFps:"Headset FPS","头显帧率","ヘッドセット FPS";
    ServerFps:"PC FPS","电脑帧率","PC FPS";
    Latency:"Total latency","总延迟","合計遅延";
    Bitrate:"Video bitrate","视频码率","映像ビットレート";
    Network:"Network","网络延迟","ネットワーク";
    Encoding:"Encode","编码耗时","エンコード";
    Decoding:"Decode","解码耗时","デコード";
    FrameP95:"Frame time · P95","帧间隔 · P95","フレーム間隔 · P95";
    Lost:"Lost packets / s","丢包数 / 秒","パケット損失 / 秒";
    NoData:"Live data will appear when you start streaming.","串流开始后，这里会显示实时数据。","配信を始めるとライブデータが表示されます。";
    History:"Latency history","延迟趋势","遅延の推移";
    Seconds:"Last 90 samples","最近 90 次采样","直近 90 サンプル";
    Export:"Save report","保存报告","レポートを保存";
    Exported:"Report saved","报告已保存","レポートを保存しました";
    ExportHint:"Saved beside PlumeVR.exe without device names or IP addresses.","文件保存在 PlumeVR.exe 同一目录，不含设备名和 IP 地址。","PlumeVR.exe と同じフォルダーに保存しました。デバイス名と IP アドレスは含まれません。";
    Samples:"P95 uses up to 180 recent headset frame intervals.","P95 根据最近最多 180 帧的头显帧间隔计算。","P95 は直近最大 180 フレームの表示間隔から計算します。";
    VideoProfile:"Video profile","画面预设","映像プリセット";
    Edit:"Adjust","调整","変更";
    Original:"Original","保持原画","オリジナル";
    Lite:"Light","轻量","軽量";
    Balanced:"Balanced","均衡","バランス";
    High:"High quality","高画质","高画質";
    Custom:"Custom","自定义","カスタム";
    AsIs:"Keep the original video settings","保留原有视频参数","元の映像設定を維持";
    Unchanged:"Unchanged","不改变原参数","変更なし";
    Different:"Profiles change resolution and bitrate. Original restores your initial video settings.","预设会调整分辨率和码率。选择「保持原画」可恢复最初的视频设置。","プリセットは解像度やビットレートを変更します。オリジナルで元の設定に戻せます。";
    EyeWidth:"Width per eye","单眼宽度","片目の幅";
    Rate:"Refresh rate","刷新率","リフレッシュレート";
    Cap:"Bitrate limit","码率上限","上限ビットレート";
    Codec:"Codec","编码格式","コーデック";
    Adaptive:"Adaptive","自适应","自動調整";
    Source:"Automatic","自动","自動";
    Applied:"Applied","已应用","適用中";
    Save:"Apply changes","应用更改","変更を適用";
    Confirm:"Confirm","确认","確認";
    Cancel:"Cancel","取消","キャンセル";
    Paired:"Paired","已配对","ペアリング済み";
    Pending:"Awaiting approval","等待授权","承認待ち";
    Trust:"Pair","配对","ペアリング";
    Manual:"Pair by IP","通过 IP 配对","IP でペアリング";
    ManualHelp:"For a missing headset, enter the hostname and private IPv4 shown in its lobby.","如果未发现头显，请填写头显内显示的主机名和局域网 IPv4 地址。","見つからない場合は、ヘッドセットに表示されるホスト名とプライベート IPv4 を入力してください。";
    HostName:"Hostname or four digits","主机名或四位数字","ホスト名または数字 4 桁";
    HostIp:"Headset IPv4 address","头显 IPv4 地址","ヘッドセットの IPv4";
    InvalidInput:"Check the hostname and private IPv4 address.","请核对主机名和局域网 IPv4 地址。","ホスト名とプライベート IPv4 を確認してください。";
    ManualCheck:"Check both values in your headset. Only pair your own device on a trusted network.","请在头显内核对这两项信息，仅在可信网络上配对自己的设备。","ヘッドセット内の表示と一致することを確認し、信頼できるネットワークで自分の端末とペアリングしてください。";
    Existing:"This headset is already listed. Use its existing entry or forget it first.","列表中已有这台头显，请直接配对或先移除旧记录。","既に一覧にある端末です。既存の項目からペアリングするか、先に削除してください。";
    Review:"Review","核对信息","確認へ";
    Forget:"Forget","移除","削除";
    More:"Next","下一页","次へ";
    Back:"Back","上一页","前へ";
    Discovery:"Nearby and paired","发现与配对","検出済み・登録済み";
    DiscoverHint:"Start SteamVR and open the headset app on the same network.","请启动 SteamVR，并在同一局域网内打开头显应用。","SteamVR を起動し、同じ LAN 上でヘッドセットのアプリを開きます。";
    NoDevices:"No headsets yet","暂未发现头显","ヘッドセットがありません";
    Compare:"Pair only if this hostname matches the one shown in your headset.","只有在主机名与头显内显示的一致时才允许配对。","ヘッドセットに表示されたホスト名が一致する場合のみ許可してください。";
    Client:"Headset app","头显客户端","ヘッドセットアプリ";
    ClientInfo:"Use PlumeVR or the compatible ALVR v20.14.1 client.","可使用 PlumeVR 或兼容的 ALVR v20.14.1 客户端。","PlumeVR または互換性のある ALVR v20.14.1 をご利用ください。";
    PcOnly:"This changes the registration of this driver only.","只会更改当前目录中驱动的注册状态。","このフォルダーのドライバー登録だけを変更します。";
    Interrupt:"Your current SteamVR session and running VR game may close.","当前 SteamVR 会话和正在运行的 VR 游戏可能会关闭。","現在の SteamVR セッションや VR ゲームが終了する場合があります。";
    ForgetConfirm:"This headset will need approval to reconnect. An active session will disconnect.","这台头显将断开连接，重新连接时需要再次授权。","接続が切断され、再接続には再度承認が必要です。";
    ProfileConfirm:"This changes video settings. Reconnect the headset for all changes to take effect.","这会更改视频参数。重新连接头显后，所有更改都会生效。","映像設定を変更します。すべての変更は再接続後に反映されます。";
    Saved:"Saved. Reconnect to apply the video settings.","已保存，重新连接头显后生效。","保存しました。再接続すると反映されます。";
    Failed:"Action unavailable","暂时无法操作","操作できません";
    SessionHint:"Check session.json permissions and version. Back up the file before repairing it.","请检查 session.json 的读取权限和版本。修复前请先备份文件。","session.json の読み取り権限とバージョンを確認し、修復前にバックアップしてください。";
    RestartCheckHint:"SteamVR is still running. Check driver registrations and unlock any driver manifests before retrying.","SteamVR 仍在运行。请检查驱动注册情况，关闭占用驱动清单文件的程序后再试。","SteamVR は起動中です。ドライバー登録を確認し、マニフェストのロックを解除して再試行してください。";
    FailHint:"Check driver files, SteamVR and folder permissions. Refresh and try again.","请检查驱动文件、SteamVR 状态和目录写入权限，然后刷新重试。","ドライバー、SteamVR、書き込み権限を確認して再試行してください。";
    Retry:"Try again","重试","再試行";
    NotRunning:"Stopped","未启动","停止中";
    Running:"Running","运行中","実行中";
    ReadOnly:"Cannot save in this folder. Move the app to a writable folder.","当前目录不能写入，请移到有写入权限的目录。","書き込み可能なフォルダーに移動してください。";
    WriteFailed:"Couldn’t save settings","无法保存配置","設定を保存できません";
    WriteHint:"Close apps locking session.json. Check folder permissions and reconnect.","请关闭占用 session.json 的程序，检查目录写入权限，再重新连接头显。","session.json を使用中のアプリを閉じ、書き込み権限を確認して再接続してください。";
    Reconnect:"Reconnect headset after applying","应用后重新连接头显","適用後に再接続";
    AutoProfile:"Original preserves the current encoder and resolution.","默认保留原有编码和分辨率。","オリジナルでは既存のエンコーダーと解像度を維持します。";
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn primary_language_and_fallback() {
        for id in [0x0804, 0x0404, 0x0c04, 0x1004] {
            assert_eq!(Language::from_langid(id), Language::Zh)
        }
        assert_eq!(Language::from_langid(0x0411), Language::Ja);
        for id in [0, 0x0412, 0x0407, 0x0409, 0x0809, 0x040c, 0x0c0a, 0x0419] {
            assert_eq!(Language::from_langid(id), Language::En)
        }
    }
    #[test]
    fn language_roundtrip() {
        let dir = crate::storage::tests::Scratch::new();
        assert_eq!(Language::load(&dir.0), Language::Auto);
        for language in Language::ALL {
            language.save(&dir.0).unwrap();
            assert_eq!(Language::load(&dir.0), language);
        }
    }
}
