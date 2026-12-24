settings-system-power-desc = 选择器和壁纸有各自的电池限制。
settings-system-power-say = 使用电池时，{ $cap ->
        [none] 选择器没有额外上限（{ $fps }）
       *[cap] 选择器上限为 { $fps }
    }{ $idle ->
        [off] ，只适用常规的空闲暂停（{ $seconds }）
       *[on] ，无输入 { $seconds } 后视频停止
    }，并且{ $detail ->
        [full] 壁纸保持完整细节
       *[performance] 壁纸切换到性能模式
    }。
settings-system-power-off = 关闭。使用电池时，选择器和壁纸采用与接通电源时相同的限制。
settings-system-power-source = 当前电源：{ $source }
settings-system-always = 始终
settings-system-on-battery = 使用电池 · 省电开启时
settings-system-max-fps-hint = 显示器刷新率，或设为 60 让笔记本更凉爽
settings-system-idle-hint = 0 表示关闭
settings-system-battery-fps-hint = 取此值与最大帧率中较低者 · 0 表示关闭
settings-system-battery-idle-hint = 较短者生效 · 0 表示关闭
settings-system-battery-wallpaper-hint = 直接播放视频，场景 30 fps
settings-system-gpu-desc = 更改后请重新打开选择器。
settings-system-gpu-say = { $mode ->
        [low] 选择器使用 { $gpu }：它会请求集成 GPU。
        [high] 选择器使用 { $gpu }：它会请求独立 GPU。
        [none] 选择器使用 { $gpu }：由驱动决定。
        [auto] 选择器使用 { $gpu }：省电模式开启时，它优先选择低功耗 GPU。
       *[custom] 选择器使用 { $gpu }，但无法识别该值，因此按“自动”处理。
    }
settings-system-language-desc = 更改会立即生效并保存。
settings-system-language-say = { $follow ->
        [desktop] 界面语言为 { $language }，跟随桌面语言。壁纸名称和标签保持不变。
       *[chosen] 界面语言为 { $language }。壁纸名称和标签保持不变。
    }
settings-system-bug-title = 错误报告
settings-system-bug-desc = 一个可附加到问题中的文件。
settings-system-bug-say = 将版本、环境和最近的日志打包成一个文件。
settings-system-windows-title = Windows 桌面
settings-system-windows-desc = 全局热键、开机启动和 Wallpaper Engine 路径。
settings-system-windows-say = 设置打开选择器的全局热键、开机启动项和 Wallpaper Engine 路径。
settings-system-windows-hotkey-label = 全局热键
settings-system-windows-hotkey-desc = 在任意窗口打开或隐藏选择器，例如 ctrl+win+t，填 off 关闭。
settings-system-windows-autostart-label = 开机自动启动
settings-system-windows-autostart-desc = 登录系统时自动在托盘中启动。
settings-system-windows-autostart-failed = 无法更新开机启动设置：{ $error }
settings-system-windows-we-exe-label = Wallpaper Engine 路径
settings-system-windows-we-exe-desc = 可选的 wallpaper64.exe 完整路径，留空则自动检测。
tray-tooltip-hotkey = Skwd-wall ({ $hotkey })
tray-tooltip-hotkey-in-use = Skwd-wall (热键已被占用：{ $hotkey })
tray-toggle-hotkey = 显示 / 隐藏选择器 ({ $hotkey })
tray-toggle = 显示 / 隐藏选择器
tray-hotkey-conflict = 热键已被占用：{ $hotkey }
tray-autostart = 开机自启
tray-open-config = 打开配置文件 (config.json)
tray-open-logs = 打开日志文件 (skwd-wall.log)
tray-quit = 退出 Skwd-wall
