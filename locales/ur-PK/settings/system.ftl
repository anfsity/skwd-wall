settings-system-power-desc = پکر اور وال پیپرز کی بیٹری حدیں الگ ہیں۔
settings-system-power-say = بیٹری پر { $cap ->
        [none] پکر کی کوئی اضافی حد نہیں ({ $fps })
       *[cap] پکر { $fps } تک محدود رہتا ہے
    }{ $idle ->
        [off] ، صرف عام بیکار وقفہ لاگو ہوتا ہے ({ $seconds })
       *[on] ، کوئی ان پٹ نہ ہو تو { $seconds } بعد ویڈیو رک جاتی ہے
    }، اور { $detail ->
        [full] وال پیپرز پوری تفصیل برقرار رکھتے ہیں
       *[performance] وال پیپرز کارکردگی موڈ پر چلے جاتے ہیں
    }۔
settings-system-power-off = بند۔ بیٹری پر پکر اور وال پیپرز انہی حدوں کے ساتھ چلتے ہیں جو بجلی سے جڑے ہونے پر ہوتی ہیں۔
settings-system-power-source = موجودہ پاور ذریعہ: { $source }
settings-system-always = ہمیشہ
settings-system-on-battery = بیٹری پر · جب سیور چالو ہو
settings-system-max-fps-hint = ڈسپلے کی ریفریش ریٹ، یا ٹھنڈے لیپ ٹاپ کے لیے 60
settings-system-idle-hint = 0 بند کرتا ہے
settings-system-battery-fps-hint = اس اور زیادہ سے زیادہ FPS میں سے کم · 0 بند کرتا ہے
settings-system-battery-idle-hint = چھوٹا والا لاگو ہوتا ہے · 0 بند کرتا ہے
settings-system-battery-wallpaper-hint = براہ راست ویڈیو، 30 fps مناظر
settings-system-gpu-desc = تبدیلی کے بعد پکر دوبارہ کھولیں۔
settings-system-gpu-say = { $mode ->
        [low] پکر { $gpu } استعمال کرتا ہے: یہ انٹیگریٹڈ GPU مانگتا ہے۔
        [high] پکر { $gpu } استعمال کرتا ہے: یہ ڈسکریٹ GPU مانگتا ہے۔
        [none] پکر { $gpu } استعمال کرتا ہے: ڈرائیور فیصلہ کرتا ہے۔
        [auto] پکر { $gpu } استعمال کرتا ہے: بیٹری سیور فعال ہو تو یہ کم پاور والا GPU ترجیح دیتا ہے۔
       *[custom] پکر { $gpu } استعمال کرتا ہے، جسے وہ پہچانتا نہیں، اس لیے یہ خودکار کی طرح کام کرتا ہے۔
    }
settings-system-language-desc = تبدیلیاں فوراً لاگو اور محفوظ ہوتی ہیں۔
settings-system-language-say = { $follow ->
        [desktop] انٹرفیس کی زبان { $language } ہے، ڈیسک ٹاپ کے مطابق۔ وال پیپرز کے نام اور ٹیگ نہیں بدلتے۔
       *[chosen] انٹرفیس کی زبان { $language } ہے۔ وال پیپرز کے نام اور ٹیگ نہیں بدلتے۔
    }
settings-system-bug-title = بگ رپورٹ
settings-system-bug-desc = کسی مسئلے کے ساتھ لگانے کے لیے ایک فائل۔
settings-system-bug-say = ورژن، ماحول اور حالیہ لاگز ایک فائل میں جمع کریں۔
settings-system-windows-title = Windows ڈیسک ٹاپ
settings-system-windows-desc = عالمی شارٹ کٹ، خودکار آغاز اور Wallpaper Engine کا راستہ۔
settings-system-windows-say = عالمی شارٹ کٹ، لاگ ان پر خودکار آغاز اور Wallpaper Engine کا راستہ مقرر کریں۔
settings-system-windows-hotkey-label = عالمی شارٹ کٹ
settings-system-windows-hotkey-desc = کہیں سے بھی پکر کھولیں یا چھپائیں (مثلاً ctrl+win+t، یا بند کرنے کے لیے off)۔
settings-system-windows-autostart-label = Windows کے ساتھ شروع کریں
settings-system-windows-autostart-desc = سائن ان پر سسٹم ٹرے میں منیمائز ہو کر شروع ہو۔
settings-system-windows-autostart-failed = خودکار آغاز اپ ڈیٹ نہیں ہو سکا: { $error }
settings-system-windows-we-exe-label = Wallpaper Engine کا راستہ
settings-system-windows-we-exe-desc = wallpaper64.exe کا اختیاری راستہ؛ خودکار شناخت کے لیے خالی چھوڑ دیں۔
tray-tooltip-hotkey = Skwd-wall ({ $hotkey })
tray-tooltip-hotkey-in-use = Skwd-wall (شارٹ کٹ زیر استعمال ہے: { $hotkey })
tray-toggle-hotkey = پکر دکھائیں / چھپائیں ({ $hotkey })
tray-toggle = پکر دکھائیں / چھپائیں
tray-hotkey-conflict = شارٹ کٹ زیر استعمال ہے: { $hotkey }
tray-autostart = Windows کے ساتھ شروع کریں
tray-open-config = ترتیبات کھولیں (config.json)
tray-open-logs = لاگ فائل کھولیں (skwd-wall.log)
tray-quit = Skwd-wall بند کریں
