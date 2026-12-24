settings-system-power-desc = ピッカーと壁紙には別々のバッテリー制限があります。
settings-system-power-say = バッテリー時は{ $cap ->
        [none] ピッカーに追加の上限はなく（{ $fps }）
       *[cap] ピッカーは { $fps } に制限され
    }{ $idle ->
        [off] 、通常のアイドル時の一時停止のみが適用され（{ $seconds }）
       *[on] 、入力がないと { $seconds } で動画が止まり
    }、{ $detail ->
        [full] 壁紙は詳細をそのまま保ちます
       *[performance] 壁紙はパフォーマンスモードに切り替わります
    }。
settings-system-power-off = オフ。バッテリー時も、ピッカーと壁紙は AC 電源時と同じ制限で動作します。
settings-system-power-source = 現在の電源: { $source }
settings-system-always = 常時
settings-system-on-battery = バッテリー時 · セーバーがオンのとき
settings-system-max-fps-hint = リフレッシュレート、PC を涼しく保つなら 60
settings-system-idle-hint = 0 で無効
settings-system-battery-fps-hint = これと最大 FPS の低いほう · 0 で無効
settings-system-battery-idle-hint = 短いほうが優先 · 0 で無効
settings-system-battery-wallpaper-hint = 動画を直接再生、シーンは 30 fps
settings-system-gpu-desc = 変更後はピッカーを開き直してください。
settings-system-gpu-say = { $mode ->
        [low] ピッカーは { $gpu } を使います: 内蔵 GPU を要求します。
        [high] ピッカーは { $gpu } を使います: ディスクリート GPU を要求します。
        [none] ピッカーは { $gpu } を使います: ドライバーが決めます。
        [auto] ピッカーは { $gpu } を使います: バッテリーセーバー中は低消費電力 GPU を優先。
       *[custom] ピッカーは { $gpu } を使いますが、認識できないため自動として動作します。
    }
settings-system-language-desc = 変更はすぐに適用され、保存されます。
settings-system-language-say = { $follow ->
        [desktop] 表示言語は { $language } (デスクトップに従う)。壁紙の名前とタグは変わりません。
       *[chosen] 表示言語は { $language } です。壁紙の名前とタグは変わりません。
    }
settings-system-bug-title = バグレポート
settings-system-bug-desc = Issue に添付する 1 つのファイル。
settings-system-bug-say = バージョン、環境、最近のログを 1 つのファイルにまとめます。
settings-system-windows-title = Windows デスクトップ
settings-system-windows-desc = グローバルホットキー、自動起動、Wallpaper Engine のパス。
settings-system-windows-say = ピッカーを開くホットキー、自動起動、Wallpaper Engine のパスを設定します。
settings-system-windows-hotkey-label = グローバルホットキー
settings-system-windows-hotkey-desc = どこからでもピッカーを開閉します（例: ctrl+win+t、off で無効）。
settings-system-windows-autostart-label = Windows 起動時に自動起動
settings-system-windows-autostart-desc = サインイン時にトレイで自動起動します。
settings-system-windows-autostart-failed = 自動起動を更新できませんでした: { $error }
settings-system-windows-we-exe-label = Wallpaper Engine のパス
settings-system-windows-we-exe-desc = wallpaper64.exe の任意のパス。空欄なら自動検出します。
tray-tooltip-hotkey = Skwd-wall ({ $hotkey })
tray-tooltip-hotkey-in-use = Skwd-wall (ホットキーは使用中です: { $hotkey })
tray-toggle-hotkey = ピッカーを表示 / 非表示 ({ $hotkey })
tray-toggle = ピッカーを表示 / 非表示
tray-hotkey-conflict = ホットキーは使用中です: { $hotkey }
tray-autostart = Windows 起動時に開始
tray-open-config = 設定ファイルを開く (config.json)
tray-open-logs = ログファイルを開く (skwd-wall.log)
tray-quit = Skwd-wall を終了
