settings-system-power-desc = للمنتقي والخلفيات حدود بطارية منفصلة.
settings-system-power-say = على البطارية { $cap ->
        [none] لا يوجد حد إضافي للمنتقي ({ $fps })
       *[cap] يُحدّ المنتقي عند { $fps }
    }{ $idle ->
        [off] ، ولا ينطبق إلا الإيقاف المؤقت العادي عند الخمول ({ $seconds })
       *[on] ، ويتوقف الفيديو بعد { $seconds } دون إدخال
    }، و{ $detail ->
        [full] تحتفظ الخلفيات بكامل التفاصيل
       *[performance] تنتقل الخلفيات إلى وضع الأداء
    }.
settings-system-power-off = متوقف. على البطارية، يعمل المنتقي والخلفيات بالحدود نفسها كما عند التوصيل بالكهرباء.
settings-system-power-source = مصدر الطاقة الحالي: { $source }
settings-system-always = دائمًا
settings-system-on-battery = على البطارية · أثناء تشغيل الموفّر
settings-system-max-fps-hint = معدل تحديث الشاشة، أو 60 لحاسوب محمول أبرد
settings-system-idle-hint = 0 يعطّله
settings-system-battery-fps-hint = الأقل بين هذا والحد الأقصى لـ FPS · 0 يعطّله
settings-system-battery-idle-hint = الأقصر هو المعتمد · 0 يعطّله
settings-system-battery-wallpaper-hint = فيديو مباشر، مشاهد بمعدل 30 fps
settings-system-gpu-desc = أعد فتح المنتقي بعد تغييره.
settings-system-gpu-say = { $mode ->
        [low] يستخدم المنتقي { $gpu }: يطلب GPU مدمجًا.
        [high] يستخدم المنتقي { $gpu }: يطلب GPU منفصلًا.
        [none] يستخدم المنتقي { $gpu }: يقرر برنامج التشغيل.
        [auto] يستخدم المنتقي { $gpu }: يفضّل GPU منخفض الطاقة أثناء تفعيل موفّر البطارية.
       *[custom] يستخدم المنتقي { $gpu }، ولا يتعرّف على هذه القيمة، لذا يعمل كأنه تلقائي.
    }
settings-system-language-desc = تُطبَّق التغييرات فورًا وتُحفظ.
settings-system-language-say = { $follow ->
        [desktop] لغة الواجهة { $language }، وهي تتبع لغة سطح المكتب. تبقى أسماء الخلفيات ووسومها كما هي.
       *[chosen] لغة الواجهة { $language }. تبقى أسماء الخلفيات ووسومها كما هي.
    }
settings-system-bug-title = تقرير خلل
settings-system-bug-desc = ملف واحد لإرفاقه ببلاغ.
settings-system-bug-say = اجمع الإصدار والبيئة والسجلات الأخيرة في ملف واحد.
settings-system-windows-title = سطح مكتب Windows
settings-system-windows-desc = الاختصار العام والتشغيل التلقائي ومسار Wallpaper Engine.
settings-system-windows-say = اضبط الاختصار العام والتشغيل عند الدخول ومسار Wallpaper Engine.
settings-system-windows-hotkey-label = الاختصار العام
settings-system-windows-hotkey-desc = إظهار أو إخفاء المنتقي من أي مكان (مثل ctrl+win+t أو off للتعطيل).
settings-system-windows-autostart-label = التشغيل مع Windows
settings-system-windows-autostart-desc = التشغيل مصغراً في شريط النظام عند تسجيل الدخول.
settings-system-windows-autostart-failed = تعذر تحديث التشغيل التلقائي: { $error }
settings-system-windows-we-exe-label = مسار Wallpaper Engine
settings-system-windows-we-exe-desc = مسار اختياري إلى wallpaper64.exe؛ اتركه فارغاً للاكتشاف التلقائي.
tray-tooltip-hotkey = Skwd-wall ({ $hotkey })
tray-tooltip-hotkey-in-use = Skwd-wall (الاختصار قيد الاستخدام: { $hotkey })
tray-toggle-hotkey = إظهار / إخفاء المنتقي ({ $hotkey })
tray-toggle = إظهار / إخفاء المنتقي
tray-hotkey-conflict = الاختصار قيد الاستخدام: { $hotkey }
tray-autostart = التشغيل مع Windows
tray-open-config = فتح الإعدادات (config.json)
tray-open-logs = فتح ملف السجل (skwd-wall.log)
tray-quit = إنهاء Skwd-wall
