use super::UiLanguage;
use std::borrow::Cow;

impl UiLanguage {
    pub(crate) fn diagnostic<'a>(self, message: &'a str) -> Cow<'a, str> {
        if self == Self::ZhCn {
            return Cow::Borrowed(message);
        }
        if let Some((path, detail)) = message
            .strip_prefix("写入 ")
            .and_then(|rest| rest.rsplit_once(" 失败："))
        {
            let heading = match self {
                Self::En => format!("Could not write {path}"),
                Self::Ja => format!("{path} に書き込めませんでした"),
                Self::ZhCn => unreachable!(),
            };
            return Cow::Owned(format!("{heading}\n{detail}"));
        }
        let Some((context, detail)) = message.split_once('：') else {
            return Cow::Borrowed(self.editor_message(message));
        };
        let (english, japanese) = match context {
            "无法读取界面设置" => (
                "Could not read interface settings",
                "画面設定を読み込めませんでした",
            ),
            "无法保存初始界面设置" => (
                "Could not save initial interface settings",
                "初回の画面設定を保存できませんでした",
            ),
            "无法读取工作区" => (
                "Could not read the workspace",
                "ワークスペースを読み込めませんでした",
            ),
            "工程校验失败" => (
                "Project validation failed",
                "プロジェクトの検証に失敗しました",
            ),
            "RVP 解析失败" => (
                "Could not parse the RVP project",
                "RVP プロジェクトを解析できませんでした",
            ),
            "SVP 解析失败" => (
                "Could not parse the SVP project",
                "SVP プロジェクトを解析できませんでした",
            ),
            "RVP 序列化失败" => (
                "Could not encode the RVP project",
                "RVP プロジェクトを生成できませんでした",
            ),
            "SVP 序列化失败" => (
                "Could not encode the SVP project",
                "SVP プロジェクトを生成できませんでした",
            ),
            "无法启动 MIDI 读取线程" => (
                "Could not start MIDI import",
                "MIDI のインポートを開始できませんでした",
            ),
            "无法打开 MIDI 文件" => (
                "Could not open the MIDI file",
                "MIDI ファイルを開けませんでした",
            ),
            "无法读取 MIDI 文件" => (
                "Could not read the MIDI file",
                "MIDI ファイルを読み込めませんでした",
            ),
            "MIDI 文件格式无效或不完整" => (
                "The MIDI file is invalid or incomplete",
                "MIDI ファイルの形式が無効か不完全です",
            ),
            "无法启动音频导出" => (
                "Could not start audio export",
                "音声の書き出しを開始できませんでした",
            ),
            "高音质重录失败" => {
                ("High-quality retake failed", "高品質リテイクに失敗しました")
            }
            _ => return Cow::Borrowed(self.editor_message(message)),
        };
        let heading = self.text("", english, japanese);
        Cow::Owned(format!("{heading}\n{detail}"))
    }
}
