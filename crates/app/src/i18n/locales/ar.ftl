# Reims Studio — العربية.
# نفس مجموعة المفاتيح في en.ftl (يفرض اختبار الاكتمال التطابق).

# --- App chrome ---

nav-exit = خروج
nav-exit-tooltip = إغلاق Reims Studio
page-setup = الإعداد
page-dashboard = الجهاز الظاهري
page-engine = المحرك
page-settings = الإعدادات
page-about = حول البرنامج
page-vms = الأجهزة
vms-summary = { $count } جهاز ظاهري · قيد التشغيل: { $running } · على القرص: { $disk }
vms-summary-empty = لم يتم مسح أي أجهزة ظاهرية بعد
vms-loading = جارٍ التحميل…
vms-refresh = تحديث
vms-new-vm = جهاز ظاهري جديد
vms-empty-title = لا توجد أجهزة ظاهرية بعد
vms-empty-hint = أنشئ أول جهاز ظاهري للبدء.
vms-create-first = إنشاء جهاز ظاهري
vms-only-active-hint = هذا هو الجهاز الظاهري الوحيد حتى الآن. تظهر الأجهزة الجديدة هنا بعد إنشائها في الإعداد.
vms-scan-failed-title = تعذّر مسح مجلد الأجهزة الظاهرية
vms-scan-failed = تعذّر مسح مجلد الأجهزة الظاهرية: { $error }
vms-active = نشط
vms-state-broken = معطوب
vms-state-missing-config = التكوين مفقود
vms-running-elsewhere = يعمل في مكان آخر
vms-uptime = مدة التشغيل { $time }
vms-disk-line = القرص: المستخدَم { $actual }
vms-disk-line-full = القرص: المستخدَم { $actual } من { $virtual } · عدد اللقطات: { $count }
vms-warning-mac = نفس عنوان MAC لجهاز ظاهري آخر
vms-warning-port = المنفذ { $port } يُعاد توجيهه أيضًا بواسطة جهاز ظاهري آخر
vms-warning-installer = المثبّت مرفق لكن installer.img مفقود
vms-warning-name-mismatch = اسم التكوين لا يطابق هذا المجلد
vms-warning-engine-missing = حزمة المحرك غير مثبتة
vms-warning-engine-garbage = معرّف المحرك المسجل غير صالح
vms-engine-catalog-hint = المحرك موجود في الكتالوج — ثبّته من صفحة المحرك
vms-suspended-hint = هذا الجهاز الظاهري موقوف مؤقتًا. استئنفه من لوحة التحكم بعد التبديل إليه (التبديل يأتي في مرحلة لاحقة).
vms-images = الصور
vms-settings = إعدادات الجهاز الظاهري
vms-more = إجراءات إضافية
vms-open-folder = فتح المجلد
vms-create-snapshot = إنشاء لقطة…
vms-active-delete-note = يُحذف الجهاز الظاهري النشط من لوحة التحكم، وليس هنا.
vms-active-manage = أدر الجهاز الظاهري النشط من لوحة التحكم.
vms-img-system = قرص النظام
vms-img-installer = المثبّت
vms-img-boot = الإقلاع (OpenCore)
vms-img-firmware = البرنامج الثابت (OVMF)
vms-img-missing = مفقود
vms-img-overlay = overlay
vms-img-meta-only = التفاصيل غير متاحة — تُعرض أحجام الملفات فقط
vms-snapshots = اللقطات
vms-prepare-installer = تجهيز المثبّت…
vms-delete-desc = سيتم حذف الجهاز الظاهري { $name } وقرصه وحالته المحفوظة نهائيًا. لا يمكن التراجع عن هذا الإجراء.
vms-clone = استنساخ…
vms-clone-title = استنساخ { $name }
vms-clone-desc = سيتم إنشاء نسخة من { $name } كتراكب على قرصها. يصبح قرص المصدر للقراءة فقط طالما توجد النسخة المستنسخة، لذا أبقِ الجهاز الظاهري المصدر متوقفًا. تحصل النسخة على عنوان MAC ومنافذ جديدة؛ وقد يطلب منك الضيف تسجيل الدخول إلى الخدمات مرة أخرى.
vms-clone-action = استنساخ
vms-clone-name-label = اسم الجهاز الظاهري الجديد
vms-clone-installer = أخرج المثبّت قبل الاستنساخ: لا يمكن استنساخ جهاز ظاهري والمثبّت مرفق به.
vms-cloned = تم استنساخ الجهاز الظاهري { $name } من { $source }.
vms-storage-move-action = نقل التخزين…
vms-storage-move-title = نقل تخزين { $name }
vms-storage-move-desc = نسخ قرص الجهاز الظاهري وصورة المثبّت إلى مجلد آخر، والتحقق منهما، ثم تحويل الجهاز الظاهري إلى المجلد الجديد وحذف النسخ القديمة. يبقى الجهاز الظاهري متوقفًا أثناء ذلك.
vms-storage-move-current = التخزين الحالي: { $path }
vms-storage-move-use-default = استخدام الافتراضي
vms-storage-move-target = ستُنسخ الملفات إلى { $path }
vms-storage-move-note = يُنقل disk.qcow2 وinstaller.img فقط. تبقى vm.toml وOpenCore والبرمجيات الثابتة والرموز وصورة التهيئة في مجلد الجهاز الظاهري؛ وتستخدم تنزيلات المثبّت المستقبلية ذاكرة installers في المجلد الجديد.
vms-storage-move-start = نقل الملفات
vms-storage-move-running = نسخ الملفات: { $done } من { $total }
vms-storage-move-cancel = إلغاء النقل
vms-storage-move-cancelling = جارٍ إلغاء نقل التخزين…
vms-storage-move-cancelled = تم إلغاء نقل التخزين؛ ما زال الجهاز الظاهري يستخدم مجلده القديم.
vms-storage-move-done = تم نقل ملفات { $name } ({ $bytes }) إلى { $path }.
vms-storage-move-failed = فشل نقل التخزين: { $error }
vms-storage-move-blocked-run = أوقف الجهاز الظاهري قبل نقل تخزينه.
vms-storage-move-blocked-suspend = استأنف الحالة المعلّقة أو تجاهلها قبل نقل التخزين.
vms-storage-move-blocked-raw = الجهاز الظاهري الذي يستخدم raw-passthrough ليس لديه صورة قرص للمشغّل لنقلها.
settings-vm-storage-change = تغيير مجلد التخزين…
settings-vm-storage-note = ينقل disk.qcow2 وinstaller.img إلى مجلد آخر؛ تبقى الإعدادات والبرمجيات الثابتة في مجلد الجهاز الظاهري.
vms-started = تم تشغيل الجهاز الظاهري { $name }.
vms-stopped = تم إيقاف الجهاز الظاهري { $name }.
vms-deleted = تم حذف الجهاز الظاهري { $name }.
vms-installer-prepared = تم تجهيز المثبّت للجهاز الظاهري { $name }.
vms-not-found = لم يُعثر على الجهاز الظاهري { $name } — حدّث القائمة.
vms-already-running = الجهاز الظاهري { $name } يعمل بالفعل.
vms-conflict = يشارك الجهاز الظاهري { $name } عمليةً مع الجهاز النشط؛ الإجراءات مرفوضة.
vms-not-running = الجهاز الظاهري { $name } لا يعمل.
vms-start-broken = تعذّر تشغيل { $name }: { $reason }
vms-start-needs-engine = تعذّر تشغيل { $name }: حزمة محركه غير مثبتة.
vms-start-missing-files = تعذّر تشغيل { $name }: قرص النظام أو صورة الإقلاع مفقودة.
vms-start-blocked-installer = تعذّر تشغيل { $name }: المثبّت مرفق لكن installer.img مفقود. استخدم «تجهيز المثبّت…» في قسم الصور.
action-kind-doctor = فحص المضيف
action-kind-catalog = تحديث الكتالوج
action-kind-install = تثبيت المحرك
action-kind-vm = إنشاء الجهاز الظاهري
action-kind-launch = تشغيل الجهاز الظاهري
action-kind-restart = إعادة تشغيل الجهاز الظاهري

# --- Setup wizard frame ---

setup-title = إعداد Reims Studio
setup-subtitle = جهاز ظاهري محمول بنظام macOS
setup-step-of = الخطوة { $current } من { $total }
step-welcome = مرحبًا
step-doctor = فحص هذا الجهاز
step-engine = اختيار محرك
step-configure = تكوين نظام الضيف
step-install = تثبيت macOS
rail-done = تم
rail-in-progress = قيد التنفيذ
rail-pending = في الانتظار
action-back = رجوع
action-run-checks = تشغيل الفحوصات
action-continue = متابعة
action-create-vm = إنشاء الجهاز الظاهري والمتابعة
action-continue-installer = المتابعة إلى مثبّت macOS
action-open-dashboard = فتح لوحة التحكم
action-skip-setup = تخطي الإعداد

continue-doctor-running = فحوصات المضيف ما زالت قيد التشغيل.
continue-doctor-first = شغّل فحوصات المضيف أولًا.
continue-doctor-blockers = أصلح المشكلات الحاجبة أولًا.
continue-doctor-ack = أكّد النتائج التحذيرية للمتابعة.
continue-engine-first = نزّل وثبّت المحرك المحدد أولًا.
continue-vm-creating = جارٍ إنشاء الجهاز الظاهري…
continue-guest-settings = أكمل إعدادات نظام الضيف قبل المتابعة.
continue-macos-unsupported = لا يستطيع المثبّت المرفق تثبيت macOS { $version}؛ أحدث عائلة مدعومة هي { $newest }.
continue-macos-too-new = لا يعمل macOS { $version } إلا على أجهزة Mac المزوّدة بـ Apple Silicon، لذلك لا يمكن تشغيله في جهاز افتراضي Intel؛ أحدث عائلة مدعومة هي { $newest }.
continue-macos-build-online = لا يمكن تثبيت البناء { $version } إلا من صورة تثبيت دون اتصال؛ أحدث عائلة مدعومة هي { $newest }.
continue-installer-preparing = جارٍ تجهيز مثبّت macOS…
continue-vm-starting = جارٍ تشغيل الجهاز الظاهري…
continue-installer-failed = فشل المثبّت. اضغط «إعادة محاولة المثبّت» للمحاولة مرة أخرى.
continue-qemu-waiting = في انتظار بدء QEMU…
continue-vm-failed = لم يبدأ الجهاز الظاهري. اضغط «تشغيل الجهاز الظاهري» للمحاولة مرة أخرى.

# --- Welcome step and the language picker ---

welcome-title = مرحبًا بك في Reims Studio
welcome-greeting = مرحبًا!
welcome-body-lead = شغّل macOS Tahoe على Windows وLinux دون بناء أي شيء.
welcome-body-detail = يتحقق البرنامج من جهازك، وينزّل محركًا موثّقًا، ويرفق مثبّت macOS، ويشغّل الجهاز الظاهري. الشيء الوحيد الذي ستحتاج إلى تنزيله بنفسك هو macOS.
welcome-body-note = لا يُنزَّل شيء حتى تختار محركًا.
language-title = اللغة
language-subtitle = اختر لغة. يمكنك تغييرها لاحقًا من الإعدادات.
language-search-placeholder = ابحث في اللغات…
language-system = النظام
language-follow-system = لغة النظام
language-system-unsupported = لغة نظامك ({ $tag }) غير متاحة بعد.
language-no-match = لا توجد لغات تطابق «{ $query }».
language-saved = تم تحديث اللغة.
language-not-saved = لم تُحفظ اللغة: { $error }
appearance-not-saved = لم يُحفظ المظهر: { $error }

# --- Floating update card ---

update-available = تحديث متاح
update-pill = التحديث v{ $version }
update-available-body = الإصدار { $version } متاح. لديك v{ $current }.
update-download = تنزيل
update-downloading = جارٍ تنزيل v{ $version }
update-progress = { $done } / { $total } · { $rate }/ث
update-progress-done = تم تنزيل { $done } · { $rate }/ث
update-ready = التحديث جاهز
update-ready-body = تم تنزيل الإصدار { $version } والتحقق منه.
update-restart-install = أعد التشغيل للتثبيت
update-failed = فشل التحديث
update-retry = إعادة المحاولة
update-cancel = إلغاء
update-collapse = طيّ بطاقة التحديث
update-dismiss = تجاهل التحديث
github-star = ضع نجمة على GitHub
github-starred = لقد وضعت نجمة ✓
github-star-title = هل يعجبك Reims Studio؟
github-star-body = ضع نجمة للمشروع على GitHub — هذا يساعد الآخرين في العثور عليه.
github-star-later = لاحقًا
github-star-dismiss = تجاهل
engine-update-available = تحديث المحرك متاح
engine-update-available-body = يتوفر إصدار أحدث من محرك { $channel }: { $new }. هذا الجهاز الظاهري يستخدم { $current }.
engine-update-ready-body = تم تنزيل إصدار المحرك { $channel } { $new } وهو جاهز للتطبيق.
engine-update-install = تحديث المحرك
engine-update-apply = تطبيق التحديث
engine-update-view = عرض الإصدار
engine-update-dismiss = تجاهل تحديث المحرك
engine-update-collapse = طيّ شريط تحديث المحرك
engine-update-expand = توسيع شريط تحديث المحرك
engine-update-meta = بُني في { $date } · { $size }
engine-update-running-note = الجهاز الظاهري يعمل: ينتهي التنزيل أولًا، ويُطبَّق التحديث بعد الإيقاف.
engine-update-suspended-note = لهذا الجهاز الظاهري حالة معلّقة: استأنفها أو تخلَّص منها قبل تطبيق المحرك الجديد.

# --- Doctor fix help modal ---

help-steps = الخطوات
help-docs = الوثائق الرسمية
help-close = إغلاق

# --- Settings: appearance ---

settings-appearance-eyebrow = التفضيلات
settings-appearance-title = المظهر
appearance-note = يشترك الوضعان الداكن والفاتح في متغيرات التصميم نفسها من shadcn، لذلك لا يتغير التخطيط فجأة أبدًا.
appearance-light = السمة الفاتحة
appearance-dark = السمة الداكنة
appearance-system = سمة النظام
appearance-following = تتبع سمة نظامك ({ $mode }).
appearance-current = حاليًا: { $mode }.
appearance-mode-light = فاتحة
appearance-mode-dark = داكنة
appearance-base-color = اللون الأساسي
appearance-accent = اللمسة: { $accent }
appearance-accent-label = اللمسة
appearance-accent-none = لا شيء
appearance-radius = نصف قطر الزوايا
appearance-autoupdate = التحقق من التحديثات تلقائيًا
appearance-autoupdate-note = من إصدارات GitHub؛ سيعيد التثبيت تشغيل البرنامج.
appearance-update-channel = قناة تحديث المشغّل
appearance-update-channel-note = يتبع Stable الإصدارات المنشورة، بينما تتبع Alpha وDev الإصدارات الأولية على GitHub.
app-update-channel-stable = Stable
app-update-channel-alpha = Alpha
app-update-channel-dev = Dev
engine-updates-title = تحديثات المحرك
engine-updates-note = تقديم إصدارات محرك أحدث من القنوات المحددة. اليوم يُنشر Master فقط؛ وستصبح القنوات الأخرى فعّالة عند نشرها. إلغاء تحديد كل القنوات يعطّل عروض تحديث المحرك.
engine-channel-master = Master
engine-channel-development = Development
engine-channel-patched = Patched
appearance-tray = إخفاء النافذة في منطقة الإعلامات عند إغلاقها
appearance-tray-note = إغلاق النافذة يُخفيها في منطقة إعلامات النظام (وحيثما يتعذّر الإخفاء الحقيقي، يُصغّرها إلى شريط المهام)؛ يستمر المشغّل في العمل.
cfg-shell-eyebrow = الواجهة
cfg-shell-title = منطقة الإعلامات وبدء التشغيل
cfg-autostart-app = التشغيل عند تسجيل الدخول (مخفي)
cfg-autostart-app-note = ينشئ اختصار بدء التشغيل (Windows) أو إدخال بدء التشغيل التلقائي (Linux) يُشغّل Reims Studio بـ --background، مخفيًا في منطقة الإعلامات.
cfg-autostart-app-note-no-tray = بدون أيقونة في منطقة الإعلامات، أو حيث لا يتوفر الإخفاء الحقيقي، تبقى النافذة مرئية بدل إخفائها في منطقة الإعلامات.
cfg-autostart-vm = بدء الجهاز الظاهري عند تشغيل التطبيق
cfg-autostart-vm-note = مرة واحدة عند كل تشغيل، في لوحة التحكم: يبدأ الجهاز الظاهري أو يستأنفه عند الإيقاف المؤقت.
appearance-on = مفعّل
appearance-off = معطّل
appearance-saved = حُفظ المظهر.

# --- Setup: Doctor step ---

doctor-eyebrow = التشخيص
doctor-title = فحص المضيف
doctor-meta = فحوصات حقيقية للمضيف
doctor-badge-complete = اكتملت الفحوصات
doctor-badge-not-run = لم تُشغَّل الفحوصات
doctor-checking = جارٍ فحص هذا الجهاز...
doctor-probes-hint = قد تستغرق فحوصات المضيف بضع ثوانٍ.
doctor-not-run-title = لم تُشغَّل الفحوصات بعد.
doctor-not-run-hint = اضغط «تشغيل الفحوصات» في الخطوة السابقة.
doctor-blockers =
    { $count ->
        [zero] لا عوائق
        [one] عائق واحد
        [two] عائقان
        [few] { $count } عوائق
        [many] { $count } عائقًا
       *[other] { $count } عائق
    }
doctor-warnings =
    { $count ->
        [zero] لا تحذيرات
        [one] تحذير واحد
        [two] تحذيران
        [few] { $count } تحذيرات
        [many] { $count } تحذيرًا
       *[other] { $count } تحذير
    }
doctor-passed =
    { $count ->
        [zero] لا فحوصات ناجحة
        [one] فحص واحد ناجح
        [two] فحصان ناجحان
        [few] { $count } فحوصات ناجحة
        [many] { $count } فحصًا ناجحًا
       *[other] { $count } فحص ناجح
    }
doctor-apply-fix = تطبيق الإصلاح: { $title }
doctor-how-to-fix = كيفية الإصلاح
doctor-restart = إعادة تشغيل الحاسوب
doctor-restart-confirm = انقر مرة أخرى لتأكيد إعادة التشغيل
doctor-ack-body = تحتاج النتائج التحذيرية إلى تأكيدك للمتابعة.
doctor-ack-label = أفهم النتائج التحذيرية
doctor-best-effort = بعض المعلومات عن المضيف تقريبية؛ وتُطبَّق العوائق دائمًا.
doctor-rerun = إعادة تشغيل الفحوصات

# --- Setup: Engine step ---

engine-empty-title = لا توجد إصدارات للمحرك بعد
engine-empty-hint = نزّل الفهرس المنشور من GitHub، ثم اختر إصدارًا لهذا المضيف.
engine-empty-action = التنزيل من GitHub
engine-none-channel = لا توجد إصدارات منشورة لهذه القناة بعد. حدّث من GitHub أو اختر قناة أخرى.
engine-cancel-download = إلغاء التنزيل
engine-download-failed = فشل التنزيل
engine-retry-install = إعادة محاولة التثبيت
engine-installed = تم التثبيت
engine-download-install = تنزيل وتثبيت
engine-ai-summary = ملخص الذكاء الاصطناعي
engine-no-changelog = لم يُنشر سجل تغييرات بعد.
engine-meta-line = ABI { $abi } · macOS { $range } · { $size }
kv-channel = القناة
kv-host = المضيف
kv-built = تاريخ البناء
kv-source-commit = إيداع المصدر
kv-qemu-commit = إيداع QEMU
engine-history = سجل الإيداعات
engine-copy-url = نسخ رابط التنزيل
engine-open-release = فتح صفحة إصدارات GitHub
engine-select-hint = اختر إصدارًا لعرض تفاصيله.
engine-eyebrow = اختيار المحرك
engine-title = اختيار محرك
engine-meta = إصدار GitHub
engine-refresh = التحديث من GitHub
engine-source-remote = المصدر: إصدار GitHub
engine-source-cached = المصدر: نسخة محلية مخزّنة
engine-source-none = المصدر: لا شيء
action-copy = نسخ
channel-help-master = إصدار مثبَّت من المشروع الأصلي — القناة الافتراضية المحافظة.
channel-help-development = أحدث إصدارات المشروع الأصلي المثبَّتة، مع أحدث إصلاحات WHPX وiGPU (عند الطلب).
channel-help-patched = المشروع الأصلي المثبَّت بالإضافة إلى تصحيحات المشرف من `patches/*.patch` (عند الطلب).

# --- Setup: Configure step ---

cfg-eyebrow = نظام الضيف
cfg-title = تكوين الجهاز الظاهري
cfg-meta = القيم الافتراضية تعمل
cfg-system-title = النظام
cfg-hardware-title = العتاد
cfg-guest-title = أدوات الضيف والأتمتة
cfg-name = الاسم
cfg-name-placeholder = اسم الجهاز الظاهري
cfg-version-question = أي إصدار من macOS ستثبّت؟
cfg-installer-source = مصدر المثبّت
cfg-kind-online = عبر الإنترنت
cfg-kind-offline = دون اتصال
cfg-kind-custom = صورة مخصصة
cfg-kind-existing = قرص موجود
cfg-online-note = يُنزِّل صورة الاسترداد من Apple (~1 غيغابايت). يُنزَّل أحدث إصدار من macOS أثناء التثبيت.
cfg-offline-note = يُنزِّل مثبّت macOS { $version } الكامل (13-20 غيغابايت) حتى يُثبَّت الجهاز الظاهري دون شبكة. وتبقى الصورة في المجلد المحمول.
cfg-custom-note = يستخدم صورة لديك مسبقًا. لا يُنزَّل شيء: حدّد أدناه مسارًا لصورة DMG أو صورة غير معالجة.
cfg-existing-note = يستخدم صورة قرص لديك بالفعل (qcow2 أو raw أو VMDK). تُحوَّل إلى qcow2 في مجلد الجهاز الظاهري؛ لا يتغير ملفك الأصلي ولا يُنزَّل شيء.
cfg-existing-path = مسار القرص الموجود
cfg-existing-path-placeholder = <path>/to/disk.qcow2
cfg-image-path = مسار الصورة
cfg-image-path-placeholder = <path>/to/installer.dmg
cfg-storage-label = مجلد التخزين
cfg-storage-placeholder = افتراضي (داخل مجلد البيانات)
cfg-storage-browse = اختيار مجلد…
cfg-storage-browse-failed = لا يتوفر منتقي مجلدات هنا؛ اكتب مسار المجلد في الحقل بدلاً من ذلك.
cfg-storage-note = تُحفظ ملفات الجهاز الكبيرة (قرص النظام وصورة المثبّت وتنزيلات المثبّت) في { $path }. اتركه فارغًا للإبقاء عليها في مجلد البيانات.
cfg-created-title = أُنشئ الجهاز الظاهري. ما يجب فعله في استرداد macOS:
recovery-steps = في استرداد macOS: افتح «أداة القرص»، وهيّئ أكبر QEMU HARDDISK Media (~137 غيغابايت) بصيغة APFS، ثم اخرج من «أداة القرص»، واختر «إعادة تثبيت macOS» وحدّد «Macintosh HD» الجديد.
recovery-note = قرص «macOS Base System» المقفل بحجم 2.5 غيغابايت هو المثبّت نفسه، وليس هدف التثبيت؛ والقرص بحجم ~134 ميغابايت هو OpenCore. لا يستطيع البرنامج تهيئة قرص نظام الضيف: لم يبدأ تشغيل macOS بعد.
cfg-network-title = قابل للوصول من هذا الجهاز وشبكتك
cfg-fwd-ssh = SSH على هذا الجهاز فقط (127.0.0.1:2222)
cfg-fwd-smb = مشاركة الملفات على شبكتك (المنفذ 1445)
cfg-fwd-screen = مشاركة الشاشة على شبكتك (المنفذ 5900)
cfg-keymap-title = اختصارات لوحة المفاتيح لأمر CLI ‏key
cfg-keymap-raw = كما هي
cfg-keymap-mac = اختصارات macOS
cfg-keymap-note = تُرسل اختصارات macOS مفتاح Ctrl في المضيف بوصفه Cmd إلى الضيف، فينسخ key ctrl+c. تجد تعيين كل مفتاح معدِّل في الإعدادات.
cfg-network-note = تُطبَّق إعادة توجيهات الشبكة بدءًا من التشغيل التالي. الخدمة المفتوحة على شبكتك قابلة للوصول من أي جهاز على تلك الشبكة.
cfg-version-placeholder = اختيار إصدار macOS
cfg-version-label = الإصدار
cfg-version-hint = اكتب أي إصدار يستطيع المثبّت المرفق تثبيته: رقم إصدار (26.4) أو اسمًا تجاريًا (tahoe) أو latest أو بناءً للتثبيت دون اتصال.
cfg-version-recommend = يُوصى بـ 26.4+ لجميع تطبيقات Apple
cfg-version-empty = لا توجد اقتراحات مطابقة — تُحتفَظ القيمة المكتوبة.
cfg-version-latest = أحدث إصدار
cfg-ram = الذاكرة
cfg-gib = { $n } غيغابايت
cfg-ram-hint = ذاكرة المضيف الحرة ≈ { $free } غيغابايت · موصى به { $rec } غيغابايت
cfg-disk = قرص النظام
cfg-disk-hint = المساحة الحرة على وحدة التخزين المحمولة ≈ { $free } غيغابايت · موصى به { $rec } غيغابايت
cfg-disk-low-space = أكبر من المساحة الحرة المعروضة: ينمو القرص النحيف كلما ملأه macOS، فانتبه إلى المساحة الحرة.
cfg-vcpus = وحدات المعالجة الافتراضية
cfg-vcpus-hint = المضيف: { $logical } منطقية / { $physical } فعلية · موصى به { $rec }
cfg-resolution-placeholder = اختيار الدقة
cfg-resolution-label = الدقة
cfg-resolution-recommended = { $res } (موصى بها)
cfg-custom = مخصصة
cfg-native-hint = شاشتك هي { $res }؛ وهي موسومة كمُوصى بها.
cfg-default-hint = 1920x1080 هي القيمة الافتراضية المُوصى بها.
cfg-recommended-badge = موصى به

# --- Setup: Install step ---

install-eyebrow = إعداد نظام الضيف
install-title = تثبيت macOS
install-meta = قائمة التحقق
install-host-applied = طُبّقت إعدادات المضيف تلقائيًا
install-host-pending = إعدادات المضيف قيد الانتظار
install-auto-body = كل ما يلي تم تلقائيًا:
install-badge-vm = أُنشئ الجهاز الظاهري
install-badge-firmware = جُهّز البرنامج الثابت والقرص
install-badge-idle = لم يبدأ المثبّت
install-badge-preparing = جارٍ تجهيز المثبّت
install-badge-attached = أُرفق المثبّت
install-badge-failed = فشل المثبّت
install-error = خطأ المثبّت: { $error }
install-kind-online = صورة الاسترداد من Apple مرفقة باسم installer.img.
install-kind-offline = المثبّت الكامل المنزَّل مرفق باسم installer.img.
install-kind-custom = صورتك مرفقة باسم installer.img.
install-kind-existing = يتم استيراد قرصك الموجود باسم disk.qcow2.
install-qemu-running = QEMU يعمل
install-qemu-failed = لم يبدأ QEMU
install-vm-not-started = لم يبدأ الجهاز الظاهري بعد
install-launch-error = خطأ التشغيل: { $error }
install-running-note = مثبّت macOS يعمل في نافذة الجهاز الظاهري.
install-auto-start-note = يبدأ الجهاز الظاهري تلقائيًا بمجرد جاهزية المثبّت.
install-retry = إعادة محاولة المثبّت
install-start-vm = تشغيل الجهاز الظاهري
install-offline-note = تبدأ التثبيتات دون اتصال مع تعطيل شبكة الجهاز الظاهري؛ وتُستعاد الشبكة عند إخراج المثبّت.
install-clipboard-note = لتفعيل مزامنة الحافظة، نفّذ الأمر التالي في الطرفية عند بدء تشغيل macOS:
install-import-running = استيراد القرص الموجود
install-import-ready = تم استيراد القرص
install-import-progress = استيراد القرص… { $pct }%
install-import-cancel = إلغاء الاستيراد
install-import-retry = إعادة محاولة الاستيراد

# --- Doctor findings (re-rendered from code/variant/params) ---

finding-filesystem-fat = لا يستطيع FAT32 استيعاب قرص جهاز ظاهري؛ استخدم NTFS أو exFAT أو ext4 أو APFS.
finding-filesystem-exfat = يحتاج exFAT إلى ضغط QCOW2 دوري لاستعادة المساحة.
finding-filesystem-unknown = نظام الملفات { $fs } غير معروف؛ قابلية النقل غير مؤكدة.
finding-memory-warning = تتوفر { $mib } ميغابايت فقط؛ ودون 4096 ميغابايت قد تنفد ذاكرة الضيف.
finding-virtualization-blocker = فعّل VT-x أو SVM في BIOS أو UEFI.
finding-virtualization-warning = تعذّر تأكيد تفعيل المحاكاة الافتراضية في البرنامج الثابت؛ تحقق من VT-x أو SVM في BIOS أو UEFI.
finding-whpx-pending-reboot = أعد التشغيل لتفعيل WHPX قبل بدء الجهاز الظاهري.
finding-whpx-disabled = فعّل Windows Hypervisor Platform في ميزات Windows، ثم أعد التشغيل.
finding-whpx-no-hypervisor = WHPX مفعّل لكن لا يعمل أي مشرف افتراضي: فعّل VT-x أو AMD-V في البرنامج الثابت.
finding-hyperv-hypervisor-blocker = فعّل ميزة Microsoft Hyper-V Hypervisor وأعد التشغيل (dism /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all).
finding-whpx-reset-warning = يفتقر هذا الإصدار من Windows إلى WHvResetPartition: تؤدي إعادة تشغيل macOS إلى إعادة تشغيل الجهاز الظاهري كله (إعادة تشغيل باردة كحل بديل).
finding-color-depth-warning = wgpu معطّل عند عمق لون أقل من 24 بت.
finding-wgpu-warning = ما تزال الواجهة تستخدم tiny-skia عند عمق لون 16 بت.
finding-kernel-too-old = Linux { $version } قديم جدًا: قبل الإصدار 7.2 يكون udmabuf المبني على صفحات كبيرة مشوّهًا، وترتبط وحدة GPU من AMD بصفحات ضيف خاطئة. ثبّت نواة أحدث.
finding-kernel-unparseable = لا يمكن تفسير إصدار النواة.
finding-kernel-unknown = إصدار النواة مجهول.
finding-kvm-blocker = أضف المستخدم إلى مجموعة kvm وتحقق من /dev/kvm.
finding-kvm-ignore-msrs-ok = kvm.ignore_msrs=Y: تُتجاهل عمليات الوصول إلى MSR غير المدعومة، كما يُوصى به لتمرير USB.
finding-kvm-ignore-msrs-off = kvm.ignore_msrs هو N: قد يفشل تمرير USB عندما يواجه النواة MSR لا يعالجه. فعّل معامل وحدة kvm (اكتب Y في /sys/module/kvm/parameters/ignore_msrs، أو ثبّت options kvm ignore_msrs=Y) لتجاهلها.
finding-kvm-ignore-msrs-unknown = تعذّرت قراءة kvm.ignore_msrs، لذا لم يُتحقق من دعم تمرير USB.
finding-xkbcommon-x11-ok = libxkbcommon-x11 موجود: يمكن بدء الواجهة الرسومية.
finding-xkbcommon-x11-blocker = libxkbcommon-x11.so.0 مفقود: تنهار الواجهة الرسومية عند بدء التشغيل قبل أي نافذة. ثبّت libxkbcommon-x11-0 (على Debian/Ubuntu: sudo apt install libxkbcommon-x11-0).
finding-udmabuf-blocker = امنح حق القراءة والكتابة في /dev/udmabuf لضيوف AMD.
finding-udmabuf-group = امنح حق القراءة والكتابة في /dev/udmabuf لضيوف AMD. وهو مملوك لمجموعة { $group }.
finding-vulkan-no-loader = لم يُعثر على برنامج تحميل Vulkan؛ ثبّت بيئة تشغيل Vulkan لبرنامج تشغيل وحدة GPU الخاصة بك.
finding-vulkan-no-vulkaninfo = vulkaninfo غير مثبّت: تعذّر التحقق من قائمة وحدات GPU.
finding-vulkan-no-gpu = لم يُعثر على وحدة GPU متوافقة مع Vulkan؛ ليس لدى نظام الضيف ما يُنشئ به الصورة.
finding-vulkan-ge-13-below-13 = توفر وحدة GPU إصدار Vulkan { $version }، وهو أقل من 1.3 الذي يتطلبه reims-vgpu؛ يعود الجهاز الظاهري إلى VMware SVGA. حدّث برنامج تشغيل وحدة GPU (مثل Intel Graphics DCH) إن كان العتاد يدعم ذلك.
finding-vulkan-ge-13-unknown-version = تعذّرت قراءة إصدار Vulkan لوحدات GPU؛ قد يصبح reims-vgpu غير قابل للاستخدام.
finding-vm-max-map-count-unreadable = لا يمكن قراءة /proc/sys/vm/max_map_count.
finding-vm-max-map-count-low = { $count }: على وحدة GPU من NVIDIA، بعد حوالي { $uncopied } ميغابايت من { $gib } غيغابايت لجهاز ظاهري جديد، تُنسخ المخازن المؤقتة للجهاز الظاهري، وهو أمر أبطأ. ارفع القيمة إلى { $raise } في إعدادات المضيف.
finding-lru-gen-min-ttl-ms-guard-on = { $value }: عندما لا تتمكن النواة من الاحتفاظ في الذاكرة بالصفحات المستخدمة خلال آخر { $value } مللي ثانية، فإنها تنهي عملية قد تكون QEMU حتى مع توفر ذاكرة حرة. القيمة 0 تُعطّل هذا السلوك؛ وتطبّقه إعدادات المضيف.
finding-usb-warning = تحتاج أجهزة USB باستثناء الموزعات إلى قاعدة udev الخاصة بالمشروع الأصلي ومجموعة kvm؛ وتطبّق إعدادات المضيف كليهما.
finding-bridge-linux-missing = { $count } آلة افتراضية تستخدم شبكة الجسر، لكن متطلبات جسر TAP مفقودة على Linux: { $missing }. وضعا NAT والإيقاف يعملان؛ طبّق إصلاح bridge-prepare أو ثبّت ما ينقص.
finding-audio-disabled = الصوت معطّل؛ قد يعرض Safari وYouTube خطأً.
finding-audio-no-output = لا يوجد جهاز إخراج: تعمل الأجهزة الظاهرية دون صوت.
finding-audio-no-input = لا يوجد جهاز تسجيل (ميكروفون): تسجّل الأجهزة الظاهرية الصمت.
finding-desktop-windowed =
    { $count ->
        [one] تفتح آلة افتراضية واحدة نافذة، لكن هذه ليست جلسة سطح مكتب: شغّلها من جلسة سطح مكتب، أو اجعلها دون وحدة تحكم رسومية.
        [two] تفتح آلتان افتراضيتان نافذة، لكن هذه ليست جلسة سطح مكتب: شغّلهما من جلسة سطح مكتب، أو اجعلهما دون وحدة تحكم رسومية.
        [few] تفتح { $count } آلات افتراضية نافذة، لكن هذه ليست جلسة سطح مكتب: شغّلهن من جلسة سطح مكتب، أو اجعلهن دون وحدة تحكم رسومية.
        [many] تفتح { $count } آلة افتراضية نافذة، لكن هذه ليست جلسة سطح مكتب: شغّلها من جلسة سطح مكتب، أو اجعلها دون وحدة تحكم رسومية.
       *[other] تفتح { $count } آلة افتراضية نافذة، لكن هذه ليست جلسة سطح مكتب: شغّلها من جلسة سطح مكتب، أو اجعلها دون وحدة تحكم رسومية.
    }
finding-desktop-warning = لا توجد جلسة سطح مكتب؛ تعمل الأجهزة الظاهرية دون وحدة تحكم رسومية رغم ذلك.
finding-gpu-fallback-layer = يحتاج برنامج تحميل قديم أو معرّفات GPU متطابقة إلى vk-gpu-select عبر VK_ADD_LAYER_PATH.
finding-gpu-blocked-elevation = شغّل البرنامج دون صلاحيات المسؤول: يتجاهل برنامج التحميل الطبقات عند التشغيل بصلاحيات UAC.
finding-gpu-icd-none = لم يعثر فحص ICD على أي وحدة GPU فعلية.
finding-engine-not-ready = حزمة المحرك غير جاهزة بعد: { $error }
finding-guest-agent-ok = يبلّغ وكيل الضيف عن الإصدار الحالي ({ $version }).
finding-guest-agent-outdated = وكيل الضيف قديم: يبلّغ الضيف عن { $reported }، والمشغّل يحتوي على { $expected }. أعد تثبيته من أدوات الضيف في لوحة التحكم.
finding-guest-agent-legacy = وكيل الضيف هو بناء الشل القديم، وليس وكيل Rust الحالي لهذا المشغّل ({ $expected }). أعد تثبيته من أدوات الضيف في لوحة التحكم.
finding-reims-util-no-answer = مضمّن، لكن --version لم يستجب.
finding-reims-util-missing = مفقود: لا يمكن تجهيز مثبّت macOS بدونه.
finding-ambrosia-warning = البرنامج الثابت لـ arm64 غير مخزّن مؤقتًا؛ سينزّله أول تشغيل لجهاز arm64 الظاهري.
finding-vm-suspend-ok = الإيقاف المؤقت جاهز: يتم اختبار capture-replay تجريبيًا عند بدء الجهاز الظاهري ولا يتم تفعيله إلا حيث يكون النسخ دقيقًا.
finding-vm-suspend-engine = هذا المحرك لا يعلن دعم vm-suspend؛ الإيقاف المؤقت مع حفظ الحالة على القرص غير متاح.
finding-vm-suspend-opted-out = الإيقاف المؤقت معطّل بواسطة METAL2VULKAN_CAPTURE_REPLAY=0 في البيئة.
finding-vm-suspend-forced = يفرض METAL2VULKAN_CAPTURE_REPLAY=1 وضع capture-replay دون الاختبار؛ وقد يتلف برنامج التشغيل المتباعد الخامات.
finding-vm-suspend-gpu-unknown = لم يتم فحص وحدة GPU بعد: دقة الإيقاف المؤقت تحدّدها نتيجة الاختبار التجريبي للمحرك عند بدء الجهاز الظاهري.
finding-vm-memory-warning = ذاكرة الجهاز الظاهري «{ $ram }» ليست رقمًا؛ تنطلق التوصيات من { $default } ميغابايت.
finding-clip-tool-missing-warning = لم يُعثر على مساعد الحافظة reims-clip-tool المضمّن بجوار المشغّل (ولا يوجد تجاوز REIMS_CLIP_TOOL قابل للاستخدام مضبوط): تتحول مزامنة الحافظة عندئذٍ إلى مجلد التسليم المؤقت وقد لا تصل إلى سطح مكتب الضيف حتى يتوفر المساعد. أعد تثبيت الحزمة لاستعادة المساعد.
finding-usbdk-unverified-warning = تضبط آلة افتراضية تمرير USB، لكن تعذّر التحقق من تثبيت WinUSB/UsbDk. إذا لم يتصل جهاز، ثبّت UsbDk (أو برنامج WinUSB) أو حدّثه ثم حاول مجدداً.
finding-monitors-unknown-warning = تم اكتشاف جلسة Wayland أصلية (WAYLAND_DISPLAY مضبوط وDISPLAY غير مضبوط): تعداد الشاشات تقريبي عبر sysfs، لذا قد يكون وضع النافذة واختيارات شاشة الهدف غير دقيقين.

# --- Doctor panel chrome ---

doctor-area-host = المضيف والنظام
doctor-area-windows = Windows / WHPX
doctor-area-graphics = الرسوميات
doctor-area-linux = نواة Linux والأجهزة
doctor-area-audio = الصوت
doctor-area-other = فحوصات أخرى
doctor-panel-total = عدد الفحوصات { $total }، مصنّفة حسب المنطقة؛ افتح قسمًا لعرض التفاصيل.
doctor-area-all-passed =
    { $count ->
        [zero] لم ينجح أي فحص.
        [one] نجح فحص واحد.
        [two] نجح فحصان.
        [few] نجحت { $count } فحوصات.
        [many] نجح { $count } فحصًا.
       *[other] نجح { $count } فحص.
    }
doctor-area-more-passed =
    { $count ->
        [zero] لم ينجح أي فحص إضافي.
        [one] نجح فحص إضافي واحد.
        [two] نجح فحصان إضافيان.
        [few] نجحت { $count } فحوصات إضافية.
        [many] نجح { $count } فحصًا إضافيًا.
       *[other] نجح { $count } فحص إضافي.
    }

# --- Verdict / installer badges (ui/format) ---

verdict-not-run = لم تُشغَّل الفحوصات
verdict-ready = المضيف جاهز
verdict-blockers =
    { $count ->
        [one] لدى المضيف عائق واحد
        [two] لدى المضيف عائقان
        [few] لدى المضيف { $count } عوائق
        [many] لدى المضيف { $count } عائقًا
       *[other] لدى المضيف { $count } عائق
    }
verdict-ready-warnings =
    { $count ->
        [one] المضيف جاهز مع تحذير واحد
        [two] المضيف جاهز مع تحذيرين
        [few] المضيف جاهز مع { $count } تحذيرات
        [many] المضيف جاهز مع { $count } تحذيرًا
       *[other] المضيف جاهز مع { $count } تحذير
    }
installer-badge-idle = المثبّت غير مجهّز
installer-badge-failed = المثبّت: { $error }

# --- Telemetry meters ---

tel-meter-memory = الذاكرة
tel-meter-processor = المعالج
tel-meter-storage = التخزين
tel-measuring = جارٍ قياس المضيف…
tel-ram-rss = RSS نظام الضيف { $rss } · محجوز { $res } · متاح { $avail }
tel-ram-running = محجوز لنظام الضيف { $guest } · متاح للمضيف { $avail }
tel-ram-planned = متاح { $avail } من { $total } · مخطط لنظام الضيف { $res }
tel-cpu-guest = نظام الضيف { $pct }% من نواة · حمل المضيف { $load }% على { $n } وحدات معالجة منطقية
tel-cpu-running = { $vcpus } وحدة افتراضية لنظام الضيف · حمل كلي { $load }% على { $n } وحدات معالجة منطقية
tel-cpu-planned = { $n } وحدات معالجة منطقية · مخطط لنظام الضيف { $vcpus } وحدة افتراضية
tel-storage-caption = { $guest } قرص نظام الضيف · { $free } حرة على { $mount }
seg-vm-rss = RSS الجهاز الظاهري
seg-guest = الضيف
seg-system = النظام
seg-free = حر
seg-vm = الجهاز الظاهري
seg-busy = مشغول
seg-idle = خامل
seg-vm-disk = قرص الجهاز الظاهري
seg-other = آخر
tel-eyebrow = الموارد
tel-title = المضيف ونظام الضيف
tel-meta = قياسات فورية

# --- Dashboard ---

dash-state-failed = فشل: { $error }
dash-state-running = يعمل
dash-state-suspended = موقوف مؤقتًا
dash-state-stopped = متوقف
dash-uptime-line = مدة التشغيل { $time }
dash-uptime-s = { $s } ث
dash-uptime-m = { $m } د { $s } ث
dash-uptime-h = { $h } س { $m } د
dash-unknown = مجهول
snap-age-just-now = الآن للتو
snap-age-min =
    { $n ->
        [one] قبل دقيقة واحدة
        [two] قبل دقيقتين
        [few] قبل { $n } دقائق
        [many] قبل { $n } دقيقةً
       *[other] قبل { $n } دقيقة
    }
snap-age-hours =
    { $n ->
        [one] قبل ساعة واحدة
        [two] قبل ساعتين
        [few] قبل { $n } ساعات
        [many] قبل { $n } ساعةً
       *[other] قبل { $n } ساعة
    }
snap-age-yesterday = أمس
snap-age-days =
    { $n ->
        [one] قبل يوم واحد
        [two] قبل يومين
        [few] قبل { $n } أيام
        [many] قبل { $n } يومًا
       *[other] قبل { $n } يوم
    }
snap-age-months =
    { $n ->
        [one] قبل شهر واحد
        [two] قبل شهرين
        [few] قبل { $n } أشهر
        [many] قبل { $n } شهرًا
       *[other] قبل { $n } شهر
    }
snap-age-years =
    { $n ->
        [one] قبل سنة واحدة
        [two] قبل سنتين
        [few] قبل { $n } سنوات
        [many] قبل { $n } سنةً
       *[other] قبل { $n } سنة
    }
dash-engine-recorded = { $id } (مسجّل لهذا الجهاز الظاهري)
dash-engine-none = لم يُختر أي محرك — افتح صفحة المحرك.
dash-engine-channel = { $id }
kv-engine = المحرك
dash-kv-display = العرض
dash-kv-suspend = إيقاف مؤقت / استئناف
dash-suspend-supported = مدعوم
dash-suspend-needs = يتطلب محرك vm-suspend
dash-suspend-supported-engine = مدعوم من إصدار المحرك هذا
dash-suspend-needs-engine = يتطلب محركًا قادرًا على vm-suspend (صفحة المحرك)
dash-machine-eyebrow = الجهاز
dash-machine-title = نظام macOS الضيف
dash-installer-callout-title = مثبّت macOS مرفق
dash-installer-callout-body = سيبدأ هذا الجهاز الظاهري التشغيل بمثبّت macOS (الاسترداد)، وليس بالنظام المثبّت. أخرج المثبّت لبدء تشغيل Mac الخاص بك.
dash-eject-installer = إخراج المثبّت
dash-suspended-title = الجهاز الظاهري موقوف مؤقتًا
dash-suspended-body = حُفظ { $when } · { $size } · ذاكرة { $ram } ميغابايت · { $vcpus } وحدة افتراضية · { $res }. استأنف للمتابعة أو تخلَّ عن الحالة المحفوظة.
dash-saved-line = حُفظ { $when } · { $size } · استأنف للمتابعة من حيث توقفت
dash-start-hint = شغّل الجهاز الظاهري لرؤية شاشة نظام الضيف مباشرةً.
dash-bridge-healthy = الجسر يعمل بصورة سليمة
dash-bridge-unreachable = لا يمكن الوصول إلى الجسر
act-start-vm = تشغيل الجهاز الظاهري
act-stop-vm = إيقاف الجهاز الظاهري
act-suspend-vm = إيقاف الجهاز الظاهري مؤقتًا
act-resume-vm = استئناف الجهاز الظاهري
act-restart-vm = إعادة تشغيل الجهاز الظاهري
act-fullscreen-vm = الجهاز الظاهري بملء الشاشة
act-fullscreen-hotkey-unavailable = تعذّر تسجيل اختصار ملء الشاشة (ربما يكون قيد الاستخدام بالفعل).
act-force-stop-vm = إيقاف قسري للجهاز الظاهري
act-delete-vm = حذف الجهاز الظاهري
dash-stop = إيقاف
dash-tip-snapshot = لقطة (يجب إيقاف الجهاز الظاهري)
dash-suspend = إيقاف مؤقت
dash-tip-discard = التخلي عن حالة الإيقاف المؤقت
dash-tip-qmp = تحديث حالة QMP
dash-tip-restart = إعادة تشغيل الجهاز الظاهري
dash-tip-force-stop = إيقاف قسري للجهاز الظاهري (يُطفأ فورًا)
dash-tip-prepare-installer = تجهيز مثبّت macOS
dash-boot-installer-title = بدء تشغيل المثبّت بدلًا من Mac الخاص بك؟
dash-boot-installer-desc = ما زال المثبّت مرفقًا وقرصك يستخدم { $usage } بالفعل. سيبدأ الجهاز الظاهري الآن بمثبّت macOS (الاسترداد)، وليس بالنظام المثبّت.
dash-not-now = ليس الآن
dash-boot-installer-action = تشغيل المثبّت
dash-already-in-use = مستخدم بالفعل
dash-restore-title = استعادة اللقطة { $name }؟
dash-restore-desc = ستُستبدل حالة القرص الحالية بهذه اللقطة. ستفقد التغييرات التي أُجريت منذ أخذها. لا يمكن التراجع عن هذه العملية.
dash-restore-action = استعادة القرص
dash-delete-title = حذف اللقطة { $name }؟
dash-delete-desc = ستُحذف نقطة الاستعادة هذه نهائيًا. ولن يتغير القرص النشط.
dash-delete-action = حذف اللقطة
dash-create-title = إنشاء اللقطة { $name }؟
dash-create-desc = تُحفظ حالة القرص الحالية كنقطة استعادة. ولن يتغير القرص النشط.
dash-create-action = إنشاء اللقطة
dash-delete-vm = حذف الجهاز الظاهري…
dash-keep-files = الاحتفاظ بملفات القرص
dash-delete-vm-title = حذف هذا الجهاز الظاهري؟
dash-delete-vm-desc = سيتم حذف الجهاز الظاهري وقرصه وحالته المحفوظة نهائيًا. لا يمكن التراجع عن هذا الإجراء.
dash-delete-vm-desc-keep = سيتم حذف تسجيل الجهاز الظاهري وحالته المحفوظة، لكن ملفات قرصه ستبقى في مكانها. لا يمكن التراجع عن هذا الإجراء.
dash-delete-vm-action = حذف الجهاز الظاهري
dash-force-stop-title = إيقاف هذا الجهاز الظاهري قسرًا؟
dash-force-stop-desc = سيُطفأ الجهاز الظاهري فورًا، دون إيقاف تشغيل نظيف. ستفقد أعمال الضيف غير المحفوظة.
dash-force-stop-action = إيقاف قسري
dash-snap-eyebrow = اللقطات
dash-snap-title = نقاط الاستعادة
dash-snap-intro = تستبدل الاستعادة حالة القرص الحالية. وتغطي اللقطات disk.qcow2 فقط.
dash-snap-not-loaded = لم تُحمَّل اللقطات
dash-snap-not-loaded-hint = حدّث لعرض نقاط استعادة هذا الجهاز الظاهري.
dash-refresh-list = تحديث القائمة
dash-snap-list-failed = تعذّر سرد اللقطات
dash-snap-summary =
    المساحة المستخدمة { $used } من { $total } · { $count ->
        [zero] لا لقطات
        [one] لقطة واحدة
        [two] لقطتان
        [few] { $count } لقطات
        [many] { $count } لقطةً
       *[other] { $count } لقطة
    } · ترتيب السلسلة هو ترتيب الإنشاء (#1 الأقدم)
dash-snap-none = لا توجد لقطات بعد.
snap-col-name = الاسم
snap-col-created = أُنشئت
snap-col-age = العمر
snap-col-vm-state = حالة الجهاز الظاهري
snap-col-actions = الإجراءات
dash-snap-caption = تتشارك لقطات qcow2 الداخلية العناقيد مع القرص النشط.
dash-snap-latest = الأحدث
dash-snap-with-state = مع حالة الجهاز الظاهري · { $size }
dash-snap-disk-only = قرص فقط
dash-restore = استعادة
dash-delete = حذف
dash-snap-compact-hint = احذف اللقطات أعلاه لضغط القرص.
dash-snap-name-ph = اسم اختياري (تلقائي افتراضيًا)
dash-snap-take = إنشاء لقطة
dash-snap-compact = ضغط القرص
dash-resize-disk = تغيير حجم القرص
dash-resize-title = تغيير حجم القرص
dash-resize-current = الحجم الحالي: { $size }
dash-resize-new-size = الحجم الجديد
dash-resize-warning = تغيير الحجم يكبر القرص فقط ولا يمكن التراجع عنه بالتصغير. التقط لقطة قبل تغيير الحجم.
dash-resize-confirm = تغيير حجم القرص
dash-resize-pending = لم يُوسَّع APFS بعد: { $before } -> { $after }. وسّعه في طرفية الضيف ثم علّمه كمكتمل.
dash-resize-copy-cmd = نسخ أمر التوسيع
dash-resize-mark-done = تعليم كموسَّع
dash-resize-preview = { $current } -> { $new } (+{ $delta })
dash-net-title = الشبكة
dash-net-none = لا توجد منافذ مُعاد توجيهها.
dash-fwd-file-sharing = مشاركة الملفات
dash-fwd-custom-net = مخصص (شبكتك)
dash-fwd-custom-pc = مخصص (هذا الجهاز)
dash-fwd-line = { $label }: { $addr } ← الضيف: { $port }
dash-scope-pc = هذا الجهاز فقط
dash-scope-net = شبكتك
dash-remove = إزالة
dash-add-ssh = إضافة SSH
dash-add-file-sharing = إضافة مشاركة الملفات
dash-add-screen-sharing = إضافة مشاركة الشاشة
dash-host-port = منفذ المضيف
dash-guest-port = منفذ نظام الضيف
dash-every-interface = كل الواجهات
dash-add-forward = إضافة إعادة توجيه
dash-net-note = ستسري التغييرات بدءًا من التشغيل التالي. إعادات التوجيه على كل الواجهات قابلة للوصول من أي جهاز على شبكتك.
dash-net-firewall-note = قد يطلب جدار الحماية السماح لـ QEMU على الشبكات الخاصة لهذه الإعادات. اسمح بالشبكات الخاصة فقط: لا حاجة إلى أي إعادة توجيه لكي يصل هذا المضيف إلى نظام الضيف، ولن يُطلب أي منها ما دام هذا القسم لا يحتوي على إعادة توجيه إلى كل الواجهات.
dash-net-mode-nat = الشبكة: NAT (شبكة المستخدم)
dash-net-mode-bridge = الشبكة: مُجسَّرة عبر { $uplink }
dash-net-mode-off = الشبكة: معطّلة (رابط إدارة فقط)
net-mode-title = وضع الشبكة
net-mode-nat = NAT
net-mode-bridge = جسر
net-mode-off = معطّل
net-mode-bridge-note = ينضم الضيف إلى شبكة هذا الكمبيوتر عبر المحول المُختار ويحصل على عنوانه الخاص في شبكتك المحلية.
net-mode-off-note = الضيف بدون شبكة: لا يستطيع الوصول إلى شبكة هذا الكمبيوتر أو الإنترنت. تستمر أدوات الحافظة والملفات في العمل عبر رابط الإدارة.
net-uplink-label = محول الرابط الصاعد
net-uplink-pick = اختر محول الرابط الصاعد…
net-uplink-required = اختر محول رابط صاعد سلكيًا أولًا — لا يمكن لوضع الجسر أن يبدأ بدونه.
net-uplink-none = لم تُدرج أي محولات بعد. شغّل فحوصات المضيف (Doctor) لتعداد محولات شبكة هذا الكمبيوتر.
net-capture-missing = تحتاج شبكة الجسر إلى برنامج تشغيل التقاط (TAP-Windows أو Npcap) لالتقاط الإطارات من المحول المادي، ولا يوجد أيٌّ منهما مثبتًا. ثبّت برنامج تشغيل TAP-Windows ثم شغّل فحوصات المضيف (Doctor) مجدداً.
net-bridge-linux-missing = تنقص متطلبات جسر TAP على Linux: { $missing }. ثبّت iproute2 وحمّل وحدة tun إذا سُمّيتا، أو طبّق إصلاح bridge-prepare في Doctor لإنشاء جسر reimsbr0. وضعا NAT والإيقاف يعملان.
net-wireless-unsupported = رابط Wi-Fi الصاعد غير مدعوم بعد
net-forwards-nat-only = إعادة توجيه المنافذ تعمل فقط مع شبكة NAT، لذا هي معطّلة في هذا الوضع.
net-bridge-stats = حركة الجسر: أُرسل { $sent } · استُلم { $received } · أُسقط { $dropped }
net-tap-stats = حركة TAP: تم إرسال { $sent } بايت · تم استلام { $received } بايت · تم إسقاط { $dropped }
act-vm-network-saved = حُفظ وضع الشبكة — سيُطبَّق عند التشغيل التالي.
act-vm-network-saved-log = حُفظ وضع الشبكة في vm.toml.
act-vm-network-not-saved = تعذّر حفظ وضع الشبكة: { $error }
dash-dns-title = DNS المضيف للضيف
dash-dns-mode-off = معطّل
dash-dns-mode-system = النظام
dash-dns-mode-doh = DoH
dash-dns-badge-active = DNS نشط
dash-dns-badge-stale = DNS قديم
dash-dns-badge-pending = DNS معلّق
dash-dns-badge-off = DNS معطّل
dash-dns-badge-still-active = DNS ما زال نشطًا
dash-dns-stale-hint = وكيل DNS الضيف يعمل، لكن ثنائيه أو إعداده أقدم من التطبيق الحالي — أعد تطبيقه في الضيف.
dash-dns-still-active-hint = DNS المضيف معطّل هنا، لكن وكيل الضيف ما زال يعمل — شغّل أمر التعطيل في الضيف لإيقافه.
dash-dns-pending-hint = DNS المضيف مفعّل، لكن وكيل الضيف لم يبلّغ عن نشاطه بعد — طبّقه في الضيف إن لم تفعل بعد.
dash-dns-off-hint = يحلّ الضيف الأسماء بنفسه؛ لا يُسأل المضيف عن شيء.
dash-dns-endpoint = نقطة نهاية DoH
dash-dns-preset-cloudflare = Cloudflare
dash-dns-preset-google = Google
dash-dns-preset-alidns = AliDNS
dash-dns-preset-custom = مخصص
dash-dns-save-endpoint = حفظ نقطة النهاية
dash-dns-test = اختبار الاستعلام
dash-dns-copy-apply = نسخ أمر التطبيق
dash-dns-copy-disable = نسخ أمر التعطيل
dash-dns-saved = تم حفظ إعدادات DNS
dash-dns-saved-log = تم حفظ إعداد DNS المضيف في vm.toml.
dash-dns-not-saved = تعذّر حفظ إعدادات DNS: { $error }
dash-dns-endpoint-invalid = لم تُحفظ نقطة نهاية DNS: { $error }
dash-dns-test-failed = فشل اختبار استعلام DNS: { $error }
dash-bridge-running = الجسر قيد التشغيل
dash-bridge-starts = يبدأ الجسر مع بدء الجهاز الظاهري
dash-clip-active = مزامنة الحافظة نشطة
dash-ime-active = جسر IME نشط
dash-ime-active-hint = يذهب نص IME في Windows مباشرةً إلى الضيف.
dash-ime-needs-agent = جسر IME مفعَّل، لكن وكيل الضيف غير متصل بعد
dash-ime-hint = هل تكتب باليابانية أو الروسية عبر IME؟ فعِّل جسر IME في الإعدادات (العرض).
dash-clip-active-hint = انسخ على أي جانب — سيظهر النص على الجانب الآخر.
dash-clip-needs-setup = تحتاج الحافظة إلى إعداد لمرة واحدة في نظام الضيف
dash-clip-setup-hint = شغّل الأمر أدناه مرة واحدة في طرفية نظام الضيف. بعدها يتزامن النسخ واللصق تلقائيًا في الاتجاهين.
dash-clip-stopped-hint = تبدأ مزامنة الحافظة مع الجهاز الظاهري؛ يوجد أمر الإعداد لمرة واحدة لنظام الضيف أدناه.
dash-clip-off = الحافظة معطّلة
dash-agent-outdated = وكيل الضيف قديم: يبلّغ الضيف عن { $reported }، والمشغّل يحتوي على { $expected }
dash-agent-legacy = وكيل الضيف هو بناء الشل القديم
dash-agent-reinstall = إعادة تثبيت وكيل الضيف
dash-clip-summary = الحافظة: { $detail }
dash-tools-intro = مزامنة الحافظة ونقل الملفات عبر شبكة نظام الضيف الخاصة.
dash-tools-clipboard = الحافظة
dash-copy-command = نسخ الأمر
dash-guest-network = شبكة نظام الضيف
dash-kv-frontmost = التطبيق الأمامي
dash-kv-guest-windows = نوافذ نظام الضيف
dash-tools-share-title = المجلد المشترك
dash-kv-on-this-pc = على هذا الجهاز
dash-share-mount-note = يُركَّب في macOS في المسار ~/ReimsShare.
dash-kv-incoming = الواردة
dash-share-incoming-note = في macOS، تظهر في ~/ReimsShare/incoming.
dash-open-share = فتح المجلد المشترك
dash-open-incoming = فتح مجلد الواردة
dash-send-to-guest = إرسال إلى تطبيق الضيف في المقدمة
dash-send-to-guest-picker = اختيار الملفات للإرسال
dash-kv-guest-url = URL نظام الضيف
dash-bridge-portal-note = بوابة الجسر في macOS (الحافظة والملفات).
dash-kv-dav = عنوان WebDAV في macOS
dash-dav-note = عنوان المجلد المشترك في macOS؛ يركّبه وكيل نظام الضيف تلقائيًا.
dash-tools-eyebrow = أدوات نظام الضيف
dash-tools-title = الملفات والحافظة
dash-insp-no-vm-toml = لا يوجد vm.toml
dash-insp-cpu = { $l } منطقية / { $p } فعلية
dash-insp-not-sampled = لم تُقَس بعد
dash-insp-qmp-no-reply = لا رد حتى الآن
dash-insp-qmp-not-queried = لم يتم الاستعلام بعد
act-yes = نعم
act-no = لا
dash-kv-graphics = الرسوميات
dash-kv-disk = القرص
dash-kv-cpu = المعالج
dash-kv-qmp = QMP
dash-kv-suspended = موقوف مؤقتًا
dash-insp-eyebrow = أداة الفحص
dash-insp-title = تفاصيل الجلسة
dash-log-hide = إخفاء سجل المشغّل
dash-log-show = إظهار سجل المشغّل
dash-log-empty = لا توجد إدخالات بعد.
dash-log-pause = إيقاف مؤقت
dash-log-resume = استئناف
dash-log-latest = الأحدث
dash-log-title = سجل المشغّل
dash-log-tab-app = التطبيق
dash-log-tab-qemu = QEMU
dash-log-tab-serial = التسلسلي
dash-log-search-placeholder = البحث في السجل…
dash-log-errors-only = الأخطاء فقط
dash-log-matches =
    { $count ->
        [zero] لا نتائج مطابقة
        [one] نتيجة مطابقة واحدة
        [two] نتيجتان مطابقتان
        [few] { $count } نتائج مطابقة
        [many] { $count } نتيجة مطابقة
       *[other] { $count } نتيجة مطابقة
    }
dash-log-match-prev = النتيجة السابقة
dash-log-match-next = النتيجة التالية
dash-log-copy-visible = نسخ المرئي
dash-log-copy-all = نسخ الكل
dash-log-refresh = تحديث
dash-log-export = تصدير التشخيص
dash-log-empty-app = لا توجد إدخالات بعد.
dash-log-empty-qemu = لا يوجد سجل QEMU بعد.
dash-log-empty-serial = لا يوجد سجل تسلسلي بعد.
dash-log-truncated = تم اقتطاع السجل — تم تجاهل الأسطر الأقدم.
dash-log-showing-last = عرض آخر { $shown } من { $total } سطرًا.
dash-log-vm-launch = تشغيل الجهاز الظاهري
dash-log-unseen =
    { $count ->
        [zero] لا أخطاء غير مشاهدة
        [one] خطأ واحد غير مشاهد
        [two] خطآن غير مشاهدان
        [few] { $count } أخطاء غير مشاهدة
        [many] { $count } خطأ غير مشاهد
       *[other] { $count } خطأ غير مشاهد
    }
dash-log-large-copy-title = نسخ سجل كبير؟
dash-log-large-copy-body =
    { $count ->
        [zero] لا شيء للنسخ.
        [one] هذا النص كبير (سطر واحد). نسخه سيضع النص كاملًا في الحافظة.
        [two] هذا النص كبير (سطران). نسخه سيضع النص كاملًا في الحافظة.
        [few] هذا النص كبير ({ $count } أسطر). نسخه سيضع النص كاملًا في الحافظة.
        [many] هذا النص كبير ({ $count } سطرًا). نسخه سيضع النص كاملًا في الحافظة.
       *[other] هذا النص كبير ({ $count } سطرًا). نسخه سيضع النص كاملًا في الحافظة.
    }
dash-log-large-copy-anyway = انسخ على أي حال
dash-log-resize-hint = اسحب لتغيير الارتفاع؛ انقر مرتين للارتفاع الافتراضي.
diag-export-title = تم تصدير حزمة التشخيص
diag-export-running = جارٍ تصدير التشخيص…
diag-export-host = فحوصات المضيف (Doctor)
diag-export-log = نتائج السجلات
diag-export-files = الملفات المضمّنة
diag-export-summary = الملخص
diag-export-checklist = قبل الإرسال
diag-export-check-attach = أرفق أرشيف .zip المصدَّر كما هو.
diag-export-check-steps = صف الخطوات التي تعيد إنتاج المشكلة.
diag-export-check-vmjson = ملف vm.json داخل الأرشيف مُنقّح مسبقاً (الأسرار محذوفة).
diag-export-check-secrets = لا ترفق settings.toml أو الرموز المميزة بشكل منفصل.
diagfinding-gpu-device-lost-title = فقدان جهاز الرسوميات
diagfinding-gpu-device-lost-desc = أبلغ جهاز الرسوميات عن خطأ فقدان الجهاز وتوقف عن الاستجابة. إعادة تشغيل الجهاز الظاهري غالباً ما تحل فقدان الجهاز لمرة واحدة.
diagfinding-gpu-vulkan-floor-title = لا يوجد جهاز رسوميات مناسب
diagfinding-gpu-vulkan-floor-desc = لم يستوفِ أي وحدة GPU فعلية أو برنامج تشغيل متطلبات Vulkan الدنيا، لذا تعذّر تشغيل الشاشة بشكل صحيح.
diagfinding-whpx-unavailable-title = تسريع الأجهزة غير متاح
diagfinding-whpx-unavailable-desc = أبلغ Windows أن برنامج WHPX غير متاح، لذا لا يمكن استخدام تسريع المحاكاة الافتراضية بالأجهزة.
diagfinding-qmp-closed-title = إغلاق قناة التحكم
diagfinding-qmp-closed-desc = أُغلقت قناة تحكم QMP أثناء استخدام الجهاز الظاهري، مما قد يقطع عمليات البدء أو الإيقاف أو المعاينة.
diagfinding-host-memory-limit-title = بلوغ حدّ ذاكرة المضيف
diagfinding-host-memory-limit-desc = رُفض تخصيص تجاوز حدّ ذاكرة المضيف للجهاز الظاهري، المشتق من ذاكرة الضيف. زيادة ذاكرة الجهاز الظاهري ترفع الحدّ.
diagfinding-low-memory-hint-title = نفاد الذاكرة في السجلات
diagfinding-low-memory-hint-desc = تذكر السجلات نفاد الذاكرة أو فشل التخصيص. إغلاق التطبيقات كثيفة الذاكرة على المضيف أو زيادة ذاكرة الجهاز الظاهري قد يساعد.
diag-export-copy-summary = نسخ الملخص
diag-export-copy-path = نسخ مسار الأرشيف
diag-export-show-folder = إظهار مجلد التقارير
diag-export-no-log-findings = لم يُعثر على أي توقيع معروف في السجلات.
diag-export-host-ok = فحوصات المضيف تبدو جيدة — لا عوائق ولا تحذيرات.
dash-preview-waiting = في انتظار أول إطار مباشر…
dash-preview-stopped-tip = الجهاز الظاهري متوقف
dash-preview-no-frame = لا إطار مباشر بعد
dash-preview-error = المعاينة غير متاحة: { $error }
dash-preview-live = معاينة حية · لقطة شاشة QMP
dash-preview-last = آخر إطار · محفوظ بينما الجهاز الظاهري متوقف
dash-preview-starts = آخر إطار · يظهر عند بدء الجهاز الظاهري
dash-preview-title = المعاينة الحية

# --- Catalog line ---

catalog-line = { $id } · { $size } · macOS { $range }
engine-built-label = { $name } من { $date }
cfg-image-browse = استعراض…
cfg-fwd-ssh-tip = آمن: يمكن الوصول إليه من هذا الجهاز فقط عبر 127.0.0.1 — لا شيء يُكشف على شبكتك. SSH إلى الضيف من المضيف.
cfg-fwd-smb-tip = يتيح للأجهزة الأخرى على شبكتك استخدام مجلدات ReimsShare المشتركة (مشاركة الملفات).
cfg-fwd-screen-tip = يتيح للأجهزة الأخرى على شبكتك عرض شاشة الضيف والتحكم بها (مشاركة الشاشة).
doctor-engine-after-choice = حزمة المحرك: ستُفحص مرة أخرى بعد اختيار محرك في الخطوة التالية — لا شيء لإصلاحه بعد في تثبيت جديد.
month-1 = ينا
month-2 = فبر
month-3 = مار
month-4 = أبر
month-5 = ماي
month-6 = يون
month-7 = يول
month-8 = أغس
month-9 = سبت
month-10 = أكت
month-11 = نوف
month-12 = ديس

# --- Host fixes (localized at display by code/variant/params) ---

fix-whpx-title = Windows Hypervisor Platform
fix-whpx-done = مفعّل بالفعل. تعمل الأجهزة الظاهرية بـ WHPX.
fix-whpx-pending = سيطلب Windows حقوق المسؤول؛ أعد التشغيل بعد التفعيل.
fix-tap-windows-title = برنامج تشغيل حزم TAP-Windows
fix-tap-windows-done = برنامج تشغيل الالتقاط مثبت بالفعل. يمكن لشبكة الوضع الجسري التقاط الإطارات.
fix-tap-windows-pending = يثبّت برنامج تشغيل TAP-Windows بصمت (إعداد برنامج التشغيل وإنشاء المحول والربط بالمحول المادي؛ تُطلب حقوق المسؤول مرة واحدة)؛ بدون معالج تثبيت.
help-tap-windows-title = تثبيت برنامج تشغيل حزم TAP-Windows
help-tap-windows-description = يقوم وضع شبكة الجسر بالتقاط الإطارات من المحول المادي عبر برنامج تشغيل حزم (Npcap أو TAP-Windows). بدونه ترفض الآلات الافتراضية في وضع الجسر البدء (لا تتأثر وضعا NAT والإيقاف). يثبّت الإصلاح برنامج تشغيل TAP-Windows بصمت من النسخة المرفقة مع المشغّل ويربط المحول بالمادي تلقائيًا (مطالبة مسؤول واحدة في موعد أقصاه أول تشغيل في وضع الجسر).
help-tap-windows-step-1 = اضغط على تثبيت TAP-Windows (في Doctor أو في قسم الجسر في المعالج) وأكّد مطالبة مسؤول Windows.
help-tap-windows-step-2 = عند الانتهاء، أعد تشغيل الفحوصات. عندها تصل الآلات الافتراضية في وضع الجسر بمحول TAP إلى الشبكة المحلية مباشرة بسرعة السلك الكاملة — تنزيلات المثبّت أسرع بنحو 4× من NAT وفق القياس.
help-tap-windows-doc-1 = TAP-Windows من المشروع الأصلي (OpenVPN)
net-tap-install = تثبيت برنامج تشغيل TAP-Windows
net-tap-speed-note = TAP مباشر: تنزيلات مثبت macOS أسرع بنحو 4× من NAT حسب القياس على المضيف المرجعي (~210 MB/min مقابل ~50 MB/min لنمو الحمولة).
fix-hyperv-hypervisor-title = Microsoft Hyper-V Hypervisor
fix-hyperv-hypervisor-done = مفعّل بالفعل. يعمل WHPX على Hypervisor الخاص به.
fix-hyperv-hypervisor-pending = سيطلب Windows حقوق المسؤول؛ أعد التشغيل بعد التفعيل.
fix-udmabuf-title = تحميل وحدة udmabuf
fix-udmabuf-detail = تصل ذاكرة نظام الضيف إلى وحدة GPU عبر /dev/udmabuf؛ وبدون هذا الجهاز قد يتعطل نظام الضيف عند دقة 4K.
fix-kvm-title = إضافة هذا المستخدم إلى kvm
fix-kvm-detail = سجّل الدخول مرة أخرى بعد هذا التغيير للوصول إلى /dev/kvm.
fix-kvm-ignore-msrs-title = تفعيل kvm.ignore_msrs
fix-kvm-ignore-msrs-detail = kvm.ignore_msrs مُعطّل: قد يفشل تمرير USB عندما يواجه النواة MSR لا يعالجه. يكتب الإصلاح Y في معامل الوحدة ويثبّت options kvm ignore_msrs=Y في modprobe.d.
fix-vm-max-map-count-title = رفع vm.max_map_count
fix-vm-max-map-count-detail = القيمة الحالية { $current }؛ والمطلوب على الأقل { $want }: على وحدة GPU من NVIDIA تُنسخ مناطق عرض نظام الضيف لولا ذلك.
fix-lru-gen-min-ttl-ms-title = تعطيل حماية MGLRU
fix-lru-gen-min-ttl-ms-detail = min_ttl_ms هو { $value }: يمكن للنواة إنهاء QEMU حتى مع بقاء ذاكرة حرة. القيمة 0 تُعطّل الحماية.
fix-usb-title = قاعدة تمرير USB
fix-usb-detail = تتيح لـ QEMU فتح أجهزة USB الخاصة بالمضيف دون صلاحيات الجذر؛ يلزم إعادة تسجيل الدخول أو إعادة توصيل الجهاز لتطبيقها.
fix-raw-disks-title = قاعدة الوصول إلى الأقراص الخام
fix-raw-disks-detail = تسمح لـ QEMU بفتح الأقراص الخام دون root: تضيف حسابك إلى مجموعة disk وتثبّت قاعدة udev لأجهزة الأقراص. سجّل الدخول مجددًا بعد التطبيق.
fix-bridge-prepare-title = إنشاء الجسر reimsbr0
fix-bridge-prepare-detail = يُنشئ جسر النواة الفارغ reimsbr0 الذي تتصل به الأجهزة الافتراضية في وضع الجسر على Linux بجهاز TAP الخاص بها. عند تشغيل آلة في وضع الجسر، ترتبط الوصلة المختارة بهذا الجسر مرة واحدة. يتطلب iproute2 (أمر ip).
fix-restart-title = إعادة تشغيل الحاسوب
fix-restart-detail = أعد التشغيل لتدخل إعدادات المضيف الجديدة حيّز التنفيذ.

# --- Toast finish ---

toast-done = { $label } — تم
toast-failed = { $label } — فشل
toast-action-review = مراجعة
toast-action-reinstall = إعادة التثبيت
toast-dismiss = إغلاق الإشعار
act-completed-in = اكتمل في { $ms } مللي ثانية

# --- Tray ---

tray-open = فتح Reims Studio
tray-quit = خروج
tray-state-running = قيد التشغيل
tray-state-stopped = متوقف
tray-state-suspended = موقوف مؤقتًا
tray-state-busy = مشغول
tray-screenshot = لقطة شاشة

# --- Fix-help modal entries ---

help-generic-title = كيفية إصلاح هذه المشكلة المكتشفة
help-generic-description = يحتاج هذا الفحص إلى تغيير خارج المشغّل. اتبع الوصف المعروض مع المشكلة.
help-generic-step-1 = اقرأ نص المشكلة أعلاه بعناية.
help-generic-step-2 = طبّق التغيير المُوصى به على المضيف.
help-generic-step-3 = اضغط «إعادة تشغيل الفحوصات» في Doctor للتحقق من النتيجة.
help-generic-doc-1 = نصوص التثبيت للمشروع الأصلي
help-virtualization-title = تفعيل المحاكاة الافتراضية العتادية
help-virtualization-description = يجب أن يكون VT-x (Intel) أو AMD-V/SVM مفعّلًا في البرنامج الثابت. لا يستطيع Reims Studio تغيير إعدادات البرنامج الثابت عنك.
help-virtualization-step-1 = احفظ عملك، ثم أعد تشغيل الجهاز.
help-virtualization-step-2 = ادخل إلى إعداد البرنامج الثابت باستخدام Del أو F2 أو F10 أو Esc عند ظهور أول شاشة بدء تشغيل.
help-virtualization-step-3 = ابحث عن Advanced / CPU Configuration / Northbridge وفعّل Intel Virtualization Technology (VT-x) أو AMD-V / SVM.
help-virtualization-step-4 = احفظ واخرج. دع الكمبيوتر يبدأ تشغيله بشكل طبيعي.
help-virtualization-step-5 = افتح Reims Studio مرة أخرى واضغط «إعادة تشغيل الفحوصات» في Doctor.
help-virtualization-doc-1 = Microsoft: تفعيل المحاكاة الافتراضية
help-virtualization-doc-2 = Intel: مقالة دعم VT-x
help-virtualization-doc-3 = AMD: AMD-V
help-whpx-title = تفعيل Windows Hypervisor Platform
help-whpx-description = WHPX هو الميزة التي يستخدمها Windows لتشغيل الأجهزة الافتراضية في QEMU. يستطيع البرنامج تفعيلها، لكن Windows سيطلب حقوق المسؤول وستلزم إعادة التشغيل.
help-whpx-step-1 = اضغط «تطبيق الإصلاح» تحت هذه المشكلة.
help-whpx-step-2 = أكّد طلب صلاحيات مسؤول Windows (UAC). لا يرفع Reims Studio صلاحياته بصمت أبدًا.
help-whpx-step-3 = عندما يعرض البرنامج «إعادة تشغيل الحاسوب»، انقر مرتين للتأكيد، أو أعد تشغيل Windows بنفسك.
help-whpx-step-4 = بعد إعادة التشغيل، افتح Reims Studio واضغط «إعادة تشغيل الفحوصات».
help-whpx-doc-1 = Microsoft: نظرة عامة على WHPX API
help-whpx-doc-2 = Microsoft: تفعيل Hyper-V
help-whpx-doc-3 = install.ps1 من المشروع الأصلي (مرجع)
help-hyperv-hypervisor-title = تفعيل Microsoft Hyper-V Hypervisor
help-hyperv-hypervisor-description = يعمل WHPX على مشرّف Microsoft Hyper-V Hypervisor نفسه، لذا لا يكفي Windows Hypervisor Platform وحده. يستطيع البرنامج تفعيل الاثنين، لكن Windows سيطلب حقوق المسؤول وستلزم إعادة التشغيل.
help-hyperv-hypervisor-step-1 = اضغط «تطبيق الإصلاح» تحت هذه المشكلة.
help-hyperv-hypervisor-step-2 = أكّد طلب صلاحيات مسؤول Windows (UAC). لا يرفع Reims Studio صلاحياته بصمت أبدًا.
help-hyperv-hypervisor-step-3 = عندما يعرض البرنامج «إعادة تشغيل الحاسوب»، انقر مرتين للتأكيد، أو أعد تشغيل Windows بنفسك.
help-hyperv-hypervisor-step-4 = بعد إعادة التشغيل، افتح Reims Studio واضغط «إعادة تشغيل الفحوصات».
help-hyperv-hypervisor-doc-1 = Microsoft: نظرة عامة على WHPX API
help-hyperv-hypervisor-doc-2 = Microsoft: تفعيل Hyper-V
help-vulkan-title = تثبيت برنامج تشغيل وحدة GPU يدعم Vulkan
help-vulkan-description = يُنشئ نظام الضيف الصورة عبر برنامج تشغيل Vulkan لوحدة GPU الخاصة بك. وبدونه لا يجد الجهاز الظاهري ما يرسم به.
help-vulkan-step-1 = ثبّت أحدث برنامج تشغيل من NVIDIA أو AMD أو Intel لوحدة GPU الخاصة بك.
help-vulkan-step-2 = أعد التشغيل إن طلب المثبّت ذلك.
help-vulkan-step-3 = اختياريًا: ثبّت حزمة Vulkan SDK للحصول على vulkaninfo، الذي يتيح لـ Doctor سرد وحدات GPU الخاصة بك.
help-vulkan-step-4 = اضغط «إعادة تشغيل الفحوصات» في Doctor. وإذا غابت أداة vulkaninfo وحدها، فهذا لم يعد خطأً.
help-vulkan-doc-1 = Khronos: حزمة Vulkan SDK
help-vulkan-doc-2 = قاعدة بيانات أجهزة Vulkan
help-vulkan-doc-3 = install-ctl.sh من المشروع الأصلي (مرجع)
help-udmabuf-title = تحميل وحدة النواة udmabuf
help-udmabuf-description = تصل ذاكرة الضيف إلى وحدة GPU عبر /dev/udmabuf. بدونها قد يتعطل الضيف عند دقة 4K.
help-udmabuf-step-1 = اضغط «تطبيق الإصلاح» تحت هذه النتيجة.
help-udmabuf-step-2 = إذا بقي /dev/udmabuf مفقودًا، أعد تشغيل الحاسوب ثم اضغط «إعادة تشغيل الفحوصات».
help-kvm-title = الوصول إلى /dev/kvm
help-kvm-description = تمنح مجموعة kvm الوصول إلى جهاز المحاكاة الافتراضية العتادي. بدونها يرفض الجهاز الظاهري البدء أو يعمل ببطء شديد.
help-kvm-step-1 = اضغط «تطبيق الإصلاح» لإضافة مستخدمك إلى مجموعة kvm.
help-kvm-step-2 = سجّل الخروج والدخول من جديد (أو أعد التشغيل) ثم اضغط «إعادة تشغيل الفحوصات».
help-vm-max-map-count-title = رفع vm.max_map_count
help-vm-max-map-count-description = تحتاج تعيينات ذاكرة الضيف إلى عدد تعيينات أعلى، خصوصًا مع بطاقات GPU من NVIDIA.
help-vm-max-map-count-step-1 = اضغط «تطبيق الإصلاح»: تُرفع القيمة الآن وتُحفظ في /etc/sysctl.d للإقلاع التالي.
help-vm-max-map-count-step-2 = اضغط «إعادة تشغيل الفحوصات» في Doctor للتحقق من القيمة الجديدة.
help-lru-gen-min-ttl-ms-title = تعطيل حماية MGLRU من الـ thrashing
help-lru-gen-min-ttl-ms-description = قيمة min_ttl_ms غير الصفرية تسمح للنواة باستعادة ذاكرة QEMU رغم توفر ذاكرة حرة، ما قد يُنهي الآلة الافتراضية.
help-lru-gen-min-ttl-ms-step-1 = اضغط «تطبيق الإصلاح» لضبطها على 0 وتثبيتها عبر tmpfiles.
help-lru-gen-min-ttl-ms-step-2 = اضغط «إعادة تشغيل الفحوصات» في Doctor للتحقق من التغيير.
help-kvm-ignore-msrs-title = تفعيل kvm.ignore_msrs
help-kvm-ignore-msrs-description = مع تعطيل kvm.ignore_msrs، يرفض النواة عمليات الوصول إلى MSR التي لا يعالجها، ما قد يُفشل تمرير USB.
help-kvm-ignore-msrs-step-1 = اضغط تطبيق الإصلاح لكتابة Y في /sys/module/kvm/parameters/ignore_msrs وتثبيت options kvm ignore_msrs=Y في /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf.
help-kvm-ignore-msrs-step-2 = اضغط «إعادة تشغيل الفحوصات» في Doctor للتحقق من التغيير.
help-usb-title = إعداد تمرير USB على المضيف
help-usb-description = على Linux، تسمح قاعدة udev لـ QEMU بفتح أجهزة USB الخاصة بالمضيف دون صلاحيات root. على Windows، ثبّت UsbDk أو اربط الجهاز ببرنامج تشغيل WinUSB (على سبيل المثال باستخدام Zadig)؛ وبدون أحدهما لا يستطيع QEMU فتح الجهاز.
help-usb-step-1 = على Linux، اضغط «تطبيق الإصلاح» لكتابة قاعدة udev وإعادة تحميل udev. على Windows، ثبّت UsbDk أو استخدم Zadig لربط الجهاز بـ WinUSB.
help-usb-step-2 = أعد توصيل الجهاز أو سجّل الدخول من جديد ثم اضغط «إعادة تشغيل الفحوصات».
help-raw-disks-title = فتح الأقراص الخام للتمرير على Linux
help-raw-disks-description = يحتاج QEMU إلى وصول القراءة والكتابة إلى جهاز القرص الخام. على Linux يأتي هذا الوصول من مجموعة disk وقاعدة udev؛ بدونهما يبقى الجهاز مغلقًا ولا يمكن عرض أي قرص خام.
help-raw-disks-step-1 = اضغط تطبيق الإصلاح: يُضاف حسابك إلى مجموعة disk وتُثبّت قاعدة udev لأجهزة الأقراص ويُعاد تحميلها.
help-raw-disks-step-2 = سجّل الدخول مجددًا (أو أعد التشغيل)، ثم اضغط «إعادة تشغيل الفحوصات» في Doctor.
help-bridge-prepare-title = تجهيز شبكة الجسر على Linux
help-bridge-prepare-description = في وضع الجسر على Linux تتصل بطاقة الضيف بجهاز TAP في النواة على جسر المضيف، لذا يحتاج المضيف إلى iproute2 و/dev/net/tun وواجهة جسر. بدونها لن تبدأ آلة الجسر (يعمل NAT والإيقاف).
help-bridge-prepare-step-1 = اضغط تطبيق الإصلاح: يُنشأ الجسر الفارغ reimsbr0 ويُفعَّل (طلب رفع صلاحيات واحد).
help-bridge-prepare-step-2 = ثم شغّل آلة الجسر: ينضم جهاز TAP والوصلة المختارة إلى reimsbr0 تلقائيًا عند أول تشغيل.
help-restart-title = إعادة تشغيل الحاسوب
help-restart-description = بعض تغييرات المضيف لا تسري إلا بعد إعادة التشغيل.
help-restart-step-1 = احفظ عملك وأغلق البرامج المفتوحة.
help-restart-step-2 = اضغط «إعادة تشغيل الحاسوب» (مرتين للتأكيد) ثم افتح Reims Studio مجددًا.
guest-window-wayland-unavailable = لا يمكن أن تعمل خيارات نافذة الضيف في جلسة Wayland أصلية: لا تكشف Wayland نوافذ التطبيقات الأخرى. سجّل الدخول عبر X11 أو XWayland لاستخدام الوضع بلا إطار أو تثبيت النسبة.

# --- About page ---

about-title = macOS على Windows وLinux
about-body = مشغّل محمول لتشغيل macOS في QEMU مع OpenCore وجسر لحافظة نظام الضيف ومعاينة مباشرة للشاشة. بدون برنامج تثبيت وبدون مفاتيح تسجيل: يوجد كل شيء في المجلد المجاور للملف التنفيذي.
about-install-eyebrow = التثبيت
about-install-title = هذا المجلد المحمول
about-meta-paths = المسارات
about-kv-root = المجلد الجذر
about-kv-settings = الإعدادات
about-kv-vm-state = حالة الجهاز الظاهري
about-kv-bridge = الجسر
about-bridge-healthy = يعمل بصورة سليمة
about-bridge-unreachable = لا يمكن الوصول إليه
about-bridge-not-running = لا يعمل حاليًا
about-kv-suspend = الإيقاف المؤقت
about-suspend-supported = مدعوم من هذا المحرك
about-suspend-not-supported = غير مدعوم من هذا المحرك
about-kv-theme = السمة
about-open-folder = فتح المجلد المحمول
about-copy-diagnostics = نسخ التشخيص
about-export-diagnostics = تصدير حزمة التشخيص
act-export-diagnostics-done = تم حفظ حزمة التشخيص في { $path }
act-export-diagnostics-failed = تعذّر تصدير التشخيص: { $error }
act-drop-too-many = يحتوي المجلد المُفلت على ملفات كثيرة جدًا (بحد أقصى { $limit })
act-drop-too-large = الملف المُفلت كبير جدًا ولا يمكن إرساله إلى الضيف: { $path }
act-guest-files-delivered-log = تم تسليم ملفات الضيف إلى { $path }
act-clipboard-files-applied-log =
    نُسخت ملفات حافظة الضيف إلى حافظة المضيف ({ $count ->
        [zero] لا ملفات في { $path }
        [one] ملف واحد في { $path }
        [two] ملفان في { $path }
        [few] { $count } ملفات في { $path }
        [many] { $count } ملفًا في { $path }
        *[other] { $count } ملف في { $path }
    })
act-clipboard-files-staged = تم حفظ ملفات الضيف في { $path }
act-clipboard-files-not-applied = تعذّر نسخ ملفات الضيف إلى حافظة المضيف؛ ستُعاد المحاولة (محفوظة في { $path })
act-clipboard-text-not-applied = تعذّر نسخ نص الضيف إلى حافظة المضيف؛ ستُعاد المحاولة ({ $error })
act-clipboard-text-skipped = تعذّر وضع نص الضيف في حافظة المضيف بعد { $attempts } محاولات؛ سيتم تخطيه ليتابع المحتوى التالي
act-clipboard-image-applied-log = نُسخت صورة حافظة الضيف إلى حافظة المضيف
act-clipboard-image-not-applied = تعذّر نسخ صورة الضيف إلى حافظة المضيف
act-clipboard-image-staged = تم حفظ صورة الضيف في { $path } (نسخ الصور إلى حافظة المضيف غير متاح هنا)
settings-display-eyebrow = العرض والمشاركة
settings-display-title = عرض الضيف والحافظة
cfg-display-title = العرض والحافظة
cfg-display-lock-aspect = قفل نسبة العرض إلى الارتفاع للنافذة
cfg-display-lock-aspect-note = يُحافظ على شكل دقة شاشة الضيف في نافذة الضيف بخطوات كاملة؛ وتفتح النافذة بارتفاع 1080px كحد أقصى، لذا فإن دقة 3840x2160 أو 2560x1440 المقفولة تُفتح بدقة 1920x1080؛ يُطبَّق عند بدء التشغيل التالي.
cfg-display-lock-aspect-fallback = يحتاج شكل هذه الدقة إلى خطوات أكبر مما يسمح به المحرك، لذا يتحول القفل إلى ضبط النافذة؛ أقرب شكل صالح هو { $shape }.
cfg-resolution-shape-note = مع تفعيل «قفل نسبة العرض إلى الارتفاع للنافذة»، تفتح النافذة بتلك النسبة بخطوات كاملة بارتفاع لا يتجاوز 1080px — فتح 3840x2160 أو 2560x1440 مقفلاً يكون عند 1920x1080. وبدون قفل، يُستخدم الحجم المختار تمامًا.
cfg-display-count = الشاشات
cfg-display-count-note = تستخدم كل الشاشات الدقة نفسها الآن؛ ويُطبَّق العدد عند بدء التشغيل التالي.
cfg-display-auto-res = الدقة التلقائية وفق الشاشة المستهدفة
cfg-display-auto-res-note = يضبط دقة شاشة الضيف وفق الشاشة المختارة عند كل تشغيل؛ ويبقى منتقي الدقة بديلًا احتياطيًا.
cfg-display-borderless = نافذة ضيف بلا إطار
cfg-display-borderless-note = يُخفي إطار نافذة الضيف أثناء تشغيل الجهاز الظاهري؛ ويُستعاد إطار النافذة عند إيقاف الجهاز الظاهري.
cfg-display-host-drop = إرسال الملفات المسحوبة إلى نافذة الضيف إلى الضيف
cfg-display-host-drop-note = تُسلَّم الملفات المسحوبة إلى نافذة المحرك إلى الضيف كسحب أصلي عند موضع المؤشر؛ يُطبَّق من بدء التشغيل التالي.
cfg-display-host-drop-unsupported = المحرك المثبّت لا يدعم السحب من المضيف — حدّث المحرك لاستخدام هذا.
cfg-display-ime-bridge = جسر IME في Windows
cfg-display-ime-bridge-note = يرسل النص المُركَّب عبر IME في Windows (CJK والرموز التعبيرية والصوت) مباشرةً إلى الضيف بدل نافذة QEMU. يتطلب وكيل الضيف؛ ويُثبَّت خطاف لوحة مفاتيح منخفض المستوى أثناء تشغيل الجهاز الظاهري.
cfg-display-ime-bridge-windows-only = Windows فقط.
cfg-fullscreen-hotkey = اختصار ملء الشاشة
cfg-fullscreen-hotkey-note = ما دامت نافذة الضيف في التركيز، يبدّل هذا الاختصار وضع ملء الشاشة (Windows فقط؛ في Linux لا يُسجَّل اختصار عام بعد). وهو لا يرسل مفاتيح إلى الضيف أبدًا. يخرج Esc أيضًا من ملء الشاشة ما دامت نافذة الضيف في التركيز (Windows فقط)، حتى لا يصبح الضيف بملء الشاشة على شاشة واحدة فخًّا أبدًا.
cfg-fullscreen-hotkey-invalid = هذا الاختصار غير صالح أو محجوز بواسطة Windows (يلزم مفتاح معدِّل، باستثناء F1-F12).
cfg-fullscreen-hotkey-windows-only = يعمل اختصار ملء الشاشة على Windows فقط.
settings-clipboard-eyebrow = الحافظة
settings-clipboard-title = سياسة مزامنة الحافظة
cfg-clipboard-enabled = مزامنة الحافظة مفعّلة
cfg-clipboard-enabled-note = عند الإيقاف، لا ينتقل أي محتوى بين المضيف والضيف في أي اتجاه.
cfg-clipboard-direction = الاتجاه
cfg-clipboard-direction-bidirectional = كلا الاتجاهين
cfg-clipboard-direction-host-to-guest = المضيف → الضيف
cfg-clipboard-direction-guest-to-host = الضيف → المضيف
cfg-clipboard-text = مزامنة النص
cfg-clipboard-text-note = ينسخ النص العادي بين حافظتي المضيف والضيف.
cfg-clipboard-files = مزامنة الملفات
cfg-clipboard-files-note = ينسخ الملفات بين حافظتي المضيف والضيف، وليس النص وحده.
cfg-clipboard-images = مزامنة الصور
cfg-clipboard-images-note = ينسخ صور PNG بين حافظتي المضيف والضيف، وليس النص وحده.
settings-shared-title = مجلدات مشتركة إضافية
settings-vm-eyebrow = الجهاز
settings-vm-title = حجم الجهاز الظاهري وأجهزته
settings-vm-ram = الذاكرة (MiB)
settings-vm-vcpus = المعالجات الافتراضية
settings-vm-save-sizing = حفظ الحجم
settings-vm-disk-controller = متحكم القرص
cfg-disk-controller-nvme = NVMe
cfg-disk-controller-ahci = SATA (AHCI)
settings-vm-graphics = الرسوميات
settings-vm-graphics-reims = reims-vgpu (مسرَّع)
settings-vm-graphics-svga = VMware SVGA (الوضع الآمن)
settings-vm-graphics-lavapipe = Lavapipe (تشخيص)
settings-vm-graphics-lavapipe-note = Lavapipe وضع تشخيصي مخزّن في vm.toml. لا يمكن اختياره هنا: لا توجد له قيمة رسوميات في reims-ctl، لذا يستخدم الجهاز الظاهري المُشغَّل جهاز المحرك الافتراضي. اختر Reims أو الوضع الآمن لتغيير الوضع المحفوظ.
settings-vm-resolution = الدقة
settings-vm-audio = الصوت (أجهزة الصوت)
settings-vm-audio-note = جهازا صوت virtio: مكبر صوت وميكروفون. يُطبَّق عند بدء التشغيل التالي.
settings-vm-next-start = تُطبَّق التغييرات عند بدء التشغيل التالي. لا يمكن تغيير متحكم القرص إلا دون مثبت مرفق.
settings-shared-default = يُشارَك مجلد ReimsShare الافتراضي فقط.
settings-shared-readonly = للقراءة فقط
act-display-saved = تم حفظ إعدادات العرض
act-display-saved-log = تم حفظ إعدادات العرض في vm.toml.
act-ime-hook-started-log = تم تثبيت خطاف جسر IME في Windows.
act-ime-hook-failed-log = تعذَّر تثبيت خطاف جسر IME في Windows: { $error }
act-ime-dispatch-dropped-log = أسقط جسر IME { $count } عبارة: كان نقل الضيف غير متاح.
act-display-not-saved = تعذّر حفظ إعدادات العرض: { $error }
act-display-save-failed-log = فشل حفظ إعدادات العرض.
act-clipboard-policy-saved = تم حفظ سياسة الحافظة
act-clipboard-policy-saved-log = تم حفظ سياسة الحافظة في vm.toml.
act-clipboard-policy-not-saved = تعذّر حفظ سياسة الحافظة: { $error }
act-vm-sizing-saved = تم حفظ حجم الجهاز الظاهري — يُطبَّق عند بدء التشغيل التالي.
act-vm-sizing-saved-log = تم حفظ حجم الجهاز الظاهري في vm.toml.
act-vm-sizing-not-saved = تعذّر حفظ حجم الجهاز الظاهري: { $error }
act-vm-disk-bus-saved = تم حفظ متحكم القرص — يُطبَّق عند بدء التشغيل التالي.
act-vm-disk-bus-saved-log = تم حفظ متحكم القرص في vm.toml.
act-vm-disk-bus-not-saved = تعذّر حفظ متحكم القرص: { $error }
act-vm-disk-bus-installer = أخرج المثبّت قبل تغيير متحكم القرص.
act-vm-graphics-saved = تم حفظ وضع الرسوميات — يُطبَّق عند بدء التشغيل التالي.
act-vm-graphics-saved-log = تم حفظ وضع الرسوميات في vm.toml.
act-vm-graphics-not-saved = تعذّر حفظ وضع الرسوميات: { $error }
act-vm-audio-saved = تم حفظ إعداد الصوت — يُطبَّق عند بدء التشغيل التالي.
act-vm-audio-saved-log = تم حفظ إعداد الصوت في vm.toml.
act-vm-audio-not-saved = تعذّر حفظ إعداد الصوت: { $error }
act-vm-resolution-saved = تم حفظ الدقة — تُطبَّق عند بدء التشغيل التالي.
act-vm-resolution-saved-log = تم حفظ الدقة في vm.toml.
act-vm-resolution-not-saved = تعذّر حفظ الدقة: { $error }
act-applies-next-start = يُطبَّق عند بدء تشغيل الجهاز الظاهري التالي
act-importing-disk = استيراد القرص الموجود…
act-importing-disk-desc = تحويل القرص إلى qcow2 في مجلد الجهاز الظاهري.
act-cancelling-import = إلغاء استيراد القرص…
act-disk-import-failed = لم يكتمل استيراد القرص
act-disk-import-failed-status = فشل استيراد القرص: { $error }
act-disk-import-failed-log = فشل استيراد القرص: { $error }
act-bridge-agent-prepare-failed-log = تعذّر تحديث ملفات وكيل نظام الضيف: { $error }
act-bridge-folders-log = تعذّر تحديث بيان المجلدات المشتركة لوكيل نظام الضيف: { $error }
about-no-engine = لم يُختر أي محرك
about-diagnostics =
    Reims Studio { $version }
    المضيف: { $host } ({ $arch })
    المجلد الجذر المحمول: { $root }
    المحرك: { $engine }
    الجهاز الظاهري: { $vm }
    الذاكرة: { $ram } ميغابايت · وحدات افتراضية: { $vcpus }
    الإيقاف المؤقت ممكن: { $suspend }
about-hl-eyebrow = ما يمكنك فعله
about-hl-title = أبرز الميزات
about-meta-features = الميزات
about-hl-lifecycle = دورة حياة الجهاز الظاهري
about-hl-lifecycle-desc = التشغيل والإيقاف والإيقاف المؤقت والاستئناف عبر reims-ctl المرفق؛ لا يبني المشغّل أبدًا أمر QEMU الخاص به.
about-hl-snapshots = اللقطات
about-hl-snapshots-desc = نقاط استعادة داخلية للقرص مع جدول يتضمن التواريخ وتأكيد استعادة وضغط QCOW2 دون نسخ القرص.
about-hl-guest-tools = أدوات نظام الضيف
about-hl-guest-tools-desc = مزامنة حافظة في الاتجاهين ومجلد مشترك WebDAV يُركَّب في macOS في المسار ~/ReimsShare؛ اسحب الملفات إلى هذه النافذة لإرسالها.
about-hl-diagnostics = التشخيص
about-hl-diagnostics-desc = معاينة مباشرة لشاشة QMP وفحوصات المضيف مع إصلاحات موجّهة وتشخيص قابل للنسخ لتقارير الأخطاء.
about-hl-portable = محمول
about-hl-portable-desc = بدون برنامج تثبيت وبدون مفاتيح تسجيل: توجد المحركات والأجهزة الظاهرية والإعدادات وذواكر التخزين المؤقت في هذا المجلد وتنتقل معه.
about-docs-eyebrow = الوثائق
about-docs-title = أدلة في هذا المستودع
about-meta-docs = docs
about-docs-body = البدء السريع والبنية المعمارية وإصدارات المحرك واستكشاف الأخطاء: الصفحات نفسها التي تربط إليها الشاشات الأخرى، في مكان واحد.
about-doc-quick-start = البدء السريع
about-doc-architecture = البنية المعمارية
about-doc-engine-builds = إصدارات المحرك
about-doc-troubleshooting = استكشاف الأخطاء
about-doc-ui-style = أسلوب الواجهة
about-doc-changelog = سجل التغييرات
about-project-eyebrow = المشروع
about-project-title = الروابط والدعم
about-project-body = توجد المصادر وملاحظات الإصدار ومتتبع المشكلات على GitHub.
about-repository = المستودع
about-releases = الإصدارات
about-report-issue = الإبلاغ عن مشكلة
about-credits-eyebrow = الاعتمادات
about-credits-title = بُني على برمجيات مفتوحة المصدر
about-meta-upstream = المشروع الأصلي
about-credits-body = iced وshadcn-iced للواجهة، وQEMU للمحاكي، وOpenCore لبرنامج بدء التشغيل، وتفرّع reims-vgpu لوحدة GPU الافتراضية.
about-credits-body2 = يُجمّع CI هذا المستودع المحركات من steelbrain/reims-vgpu (برامج تشغيل نظام الضيف ووحدة GPU) وsteelbrain/qemu-reims-vgpu (QEMU مع التعديلات المدمجة). ولا يبني المشغّل نفسه محركًا أبدًا.
about-credit-vgpu = reims-vgpu (برامج التشغيل)
about-credit-qemu = qemu-reims-vgpu (تفرّع QEMU)
about-credit-pins = الإصدارات المثبتة للمحرك ووثيقة التجميع
about-trademark = macOS علامة تجارية لشركة Apple Inc. لا يتضمن Reims Studio أي برنامج من Apple.

# --- Engine page ---

ep-summary-title = الإصدار النشط ومصدره
ep-summary-meta = من أين جاء هذا الإصدار؟
ep-kv-active = نشط للجهاز الظاهري
ep-kv-installed-here = مثبّتة هنا
ep-kv-catalog = الكتالوج
ep-no-engine = لم يُثبَّت أي محرك بعد
ep-src-remote = إصدار GitHub (حديث)
ep-src-cached = نسخة مخزّنة محليًا (دون اتصال)
ep-src-empty = لم يُنزَّل بعد
ep-summary-body = المحرك حزمة يُجمّعها CI: برامج تشغيل نظام الضيف الخاصة بـ reims-vgpu ووحدة GPU الافتراضية (steelbrain/reims-vgpu)، بالإضافة إلى QEMU مع التعديلات المدمجة (steelbrain/qemu-reims-vgpu). لا يبني هذا المشغّل محركًا أبدًا؛ فهو ينزّله ويتحقق منه ويختاره.
ep-build-docs = وثائق التجميع
ep-builds-title = الإصدارات المنشورة
ep-badge-active = نشط
ep-badge-newer = يوجد إصدار أحدث
ep-row-meta = { $size } · macOS { $range }
ep-undated = بلا تاريخ
ep-none-title = لم يُختر أي إصدار
ep-detail-empty-title = لا شيء لعرضه بعد
ep-detail-empty-hint = حدّث الكتالوج من GitHub، ثم اختر إصدارًا على اليسار.
ep-active-vm = نشط للجهاز الظاهري
ep-not-installed = غير مثبّت
ep-ready = جاهز للاستخدام
ep-use-for-vm = استخدم للجهاز الظاهري
ep-detail-title = الإصدار المحدد
ep-detail-meta = التفاصيل وملاحظات الإصدار
ep-provenance = المصدر — إصدارات المشروع الأصلي المثبتة التي جُمعت منها هذه الحزمة:
ep-kv-archive = الأرشيف
ep-kv-qemu-fork = تفرّع QEMU
ep-release-page = صفحة إصدارات GitHub

# --- Settings: remaining cards ---

set-engine-title = الإصدار النشط
set-engine-meta = تصفح وثبّت من صفحة المحرك
set-engine-none-line = لم يُختر أي محرك بعد.
set-ready-vm = جاهز للجهاز الظاهري
set-manage-engines = إدارة المحركات
set-checks-meta = تعمل تلقائيًا عند كل تشغيل
set-no-report = لا تقرير بعد.
set-probes-busy = تعمل فحوصات المضيف في الخلفية؛ وتبقى النافذة قابلة للاستخدام.
set-probes-pending = تعمل فحوصات المضيف في الخلفية وتظهر هنا عند الانتهاء.
set-last-run = آخر تشغيل: { $when }
ago-not-run = لم تُشغَّل بعد
set-checking = جارٍ الفحص…
set-run-checks = تشغيل فحوصات المضيف
set-blockers-note = تُطبَّق العوائق دائمًا؛ والتحذيرات استشارية.
set-tuning-eyebrow = ضبط إعدادات المضيف
set-tuning-title = تغييرات نظام اختيارية
set-tuning-meta = يلزم رفع الصلاحيات
set-no-tweaks = لم يقترح آخر فحص أي تعديلات على المضيف.
set-fix-all = إصلاح كل ما أمكن
set-fix-all-note = يطبّق كل إصلاح سريع على التوالي؛ سيطلب نظامك حقوق المسؤول في كل خطوة.
set-applied = طُبّق
set-needs-attention = يحتاج انتباهًا
set-apply-elevation = التطبيق مع رفع الصلاحيات
set-ports-eyebrow = متقدم
set-ports-title = المنافذ ووحدة GPU
set-bridge-port = منفذ الجسر
set-qmp-port = منفذ QMP
set-vulkan-gpu = وحدة GPU متوافقة مع Vulkan
set-gpu-placeholder = 10de:2204 (فارغ = القيمة الافتراضية للمضيف)
set-ports-note = غيّر المنافذ فقط عندما يستخدم برنامج آخر المنفذ الافتراضي بالفعل.
settings-keymap-eyebrow = إدخال الضيف
settings-keymap-title = اختصارات لوحة المفاتيح
settings-keymap-preset = الإعداد المسبق
settings-keymap-preset-raw = كما هي
settings-keymap-preset-mac = اختصارات macOS
settings-keymap-preset-custom = مخصص
settings-keymap-ctrl = Control
settings-keymap-alt = Alt / Option
settings-keymap-super = مفتاح Windows / Super
settings-keymap-shift = Shift
settings-keymap-target-ctrl = Ctrl
settings-keymap-target-alt = Option (Alt)
settings-keymap-target-meta = ⌘ Cmd
settings-keymap-target-none = تجاهل
settings-keymap-preview = { $from } → { $to } في الضيف
settings-keymap-note = تعمل الاختصارات الدقيقة أولًا، ثم صفوف المعدِّلات أعلاه. ينطبق على أمر CLI ‏key فقط — ولا تتأثر كتابة إعداد الضيف ونافذة QEMU.
settings-keymap-target-shift = Shift
settings-keymap-bindings-vm = اختصارات مخصصة — هذا الجهاز الظاهري
settings-keymap-bindings-empty-vm = لا توجد اختصارات لهذا الجهاز الظاهري بعد — أضف واحدًا أدناه.
settings-keymap-binding-host = اختصار المضيف
settings-keymap-binding-guest = اختصار الضيف
settings-keymap-binding-add = إضافة قاعدة
settings-keymap-binding-delete = حذف القاعدة
settings-keymap-binding-error = لا يمكن إرسال هذا الاختصار كما هو — صحّحه أو احذف الصف.
settings-keymap-chip-alt-space = Alt+Space → Cmd+Space
settings-keymap-chip-alt-tab = Alt+Tab → Cmd+Tab
set-save-settings = حفظ الإعدادات
set-render-command = عرض أمر QEMU
set-maint-eyebrow = الصيانة
set-maint-title = الإعداد والمجلدات
set-maint-meta = نادرًا ما يلزم
set-maint-body = تؤدي إعادة تنفيذ الإعداد إلى عرض المعالج مجددًا دون حذف الجهاز الظاهري.
set-rerun-setup = إعادة تنفيذ الإعداد
set-create-arm = إنشاء جهاز ظاهري arm64

# --- Actions: shell / tray / settings form ---

act-setup-incomplete = الإعداد غير مكتمل بعد: يجب أن يبدأ الجهاز الظاهري بنجاح.
act-setup-complete = اكتمل الإعداد. يمكنك الآن استخدام لوحة التحكم.
act-setup-skipped = تم تخطي الإعداد — فُتحت الآلات الافتراضية الموجودة على لوحة التحكم
act-setup-flag-written = تعذّر كتابة setup_done.flag: { $error }
act-setup-complete-log = اكتمل الإعداد
act-setup-flag-removed = تعذّر حذف setup_done.flag: { $error }
act-opened-doc = فُتحت الوثائق: { $url }
act-browser-failed = تعذّر بدء المتصفح: { $error }
act-copied = نُسخ إلى الحافظة.
act-opened-path = فُتح { $path }
act-could-not-open = تعذّر فتح { $path }: { $error }
act-log-paused = أُوقف السجل مؤقتًا
act-log-resumed = استؤنف السجل
act-cancelling-update = جارٍ إلغاء تنزيل التحديث…
act-window-minimized-log = طُلب إغلاق النافذة؛ صُغّرت إلى منطقة الإعلامات بدل الخروج
act-tray-hidden-log = طُلب إغلاق النافذة؛ أُخفيت في منطقة إعلامات النظام بدل الخروج
act-tray-hide-failed-log = الإخفاء الحقيقي غير متاح؛ صُغّرت إلى منطقة إعلامات النظام بدل الخروج
act-tray-start-hidden-unavailable-log = بدأ بـ --background لكن لا توجد أيقونة منطقة إعلامات متاحة؛ تبقى النافذة مرئية
act-tray-hide-on = سيؤدي إغلاق النافذة إلى إخفائها في منطقة الإعلامات (أو تصغيرها حيث يتعذّر الإخفاء).
act-tray-hide-off = سيؤدي إغلاق النافذة إلى إغلاق المشغّل.
act-tray-screenshot-copied = نُسخت لقطة الشاشة إلى الحافظة.
act-tray-screenshot-failed = فشلت لقطة الشاشة: { $error }
act-tray-autostart-on = سيُشغّل Reims Studio مخفيًا عند تسجيل الدخول.
act-tray-autostart-off = لن يُشغّل Reims Studio عند تسجيل الدخول بعد الآن.
act-tray-autostart-vm-on = سيبدأ الجهاز الظاهري عند تشغيل التطبيق.
act-tray-autostart-vm-off = لن يبدأ الجهاز الظاهري تلقائيًا عند تشغيل التطبيق بعد الآن.
act-tray-autostart-failed = تعذّر كتابة إدخال بدء التشغيل: { $error }
act-settings-tray-unavailable-hint = لم يُكتشف أي مضيف لمنطقة إعلامات النظام على سطح المكتب هذا؛ ستُصغّر النافذة إلى شريط المهام بدل إخفائها في منطقة الإعلامات (يوفّر مضيف StatusNotifier، مثل إضافة لوحة أو إضافة GNOME AppIndicator، الأيقونة).
act-settings-tray-unavailable-hint-generic = لا تتوفر أي أيقونة في منطقة الإعلامات على هذا النظام؛ ستُصغّر النافذة إلى شريط المهام بدل إخفائها في منطقة الإعلامات.
act-tray-not-saved = لم يُحفظ إعداد منطقة الإعلامات: { $error }
act-creating-vm = جارٍ إنشاء الجهاز الظاهري
act-writing-vm = جارٍ كتابة { $name } وصورة OpenCore المرتبطة
act-vm-not-created = لم يُنشأ الجهاز الظاهري
act-forward-saved = حُفظت إعادة التوجيه — ستُطبَّق عند بدء التشغيل التالي.
act-forwards-saved-log = حُفظت إعادة توجيهات الجهاز الظاهري
act-forward-not-saved = لم تُحفظ إعادة التوجيه: { $error }
act-forwards-save-failed-log = فشل حفظ إعادة التوجيهات: { $error }
act-keymap-saved = حُفظت خريطة المفاتيح — تستخدمها أوامر CLI ‏key بدءًا من التالي.
act-keymap-saved-log = حُفظت خريطة مفاتيح الجهاز الظاهري
act-keymap-not-saved = لم تُحفظ خريطة المفاتيح: { $error }
act-keymap-save-failed-log = فشل حفظ خريطة مفاتيح الجهاز الظاهري: { $error }
act-forward-exists = إعادة التوجيه تلك موجودة بالفعل.
act-remove-forward-log = أُزيلت إعادة التوجيه { $hostfwd }
act-forward-ports-invalid = منافذ إعادة التوجيه أرقام من 1 إلى 65535.
act-settings-saved-status = حُفظت الإعدادات في settings.toml.
act-settings-saved-log = حُفظت الإعدادات
act-settings-saved-title = حُفظت الإعدادات
act-settings-not-saved-status = لم تُحفظ الإعدادات: { $error }
act-settings-not-saved-title = لم تُحفظ الإعدادات

# --- Actions: Doctor ---

act-doctor-fresh = ما تزال فحوصات المضيف سارية؛ لا حاجة إلى إعادة التشغيل.
act-applying-fix = جارٍ تطبيق { $title }…
act-fix-queue-restart-left = طُبّقت كل الإصلاحات السريعة؛ وتبقى التغييرات التي تتطلب إعادة تشغيل للتطبيق اليدوي.
act-no-quick-fixes = لا توجد إصلاحات سريعة معلّقة.
act-fix-applied-status = طُبّق { $label }. { $output }
act-done-word = تم.
act-fix-applied-log = طُبّق إصلاح خاص بالمضيف: { $label }
act-restart-required-log = يلزم إعادة تشغيل لتطبيق إعدادات المضيف الجديدة
act-fix-rerunning = طُبّق الإصلاح. ويُعاد تشغيل فحوصات المضيف…
act-no-restart-pending = لا توجد إعادة تشغيل معلّقة.
act-restart-confirm = انقر «إعادة تشغيل الحاسوب» مرة أخرى للتأكيد.
act-restart-requested = طُلبت إعادة التشغيل. سيُعاد تشغيل الحاسوب.
act-all-quick-applied = طُبّقت كل الإصلاحات السريعة.
act-applying-fix-elevation = جارٍ تطبيق { $title } — سيطلب نظامك حقوق المسؤول.
act-checking-title = جارٍ فحص هذا الجهاز
act-checking-desc = فحص المضيف ووحدة GPU والأدوات المثبتة
act-doctor-done-log = اكتملت فحوصات Pre-Flight مع فحوصات المضيف
act-doctor-complete = اكتملت فحوصات المضيف. راجع النتائج في الأسفل.
act-doctor-new-first =
    { $count ->
        [one] مشكلة جديدة واحدة: { $cause }
        [two] مشكلتان جديدتان: { $cause }
        [few] { $count } مشكلات جديدة. الأولى: { $cause }
        [many] { $count } مشكلة جديدة. الأولى: { $cause }
       *[other] { $count } مشكلات جديدة. الأولى: { $cause }
    }
act-no-autofix-virtualization = فعّل VT-x أو AMD-V في إعدادات البرنامج الثابت (BIOS/UEFI)، احفظ وأعد التشغيل. لا يمكن تغيير ذلك من المشغّل.
act-no-autofix-vulkan = ثبّت بيئة تشغيل Vulkan لبرنامج تشغيل وحدة GPU (أو أدوات حزمة Vulkan SDK للتشخيص). يلزم توفر وحدة GPU لنافذة نظام الضيف.
act-no-autofix-generic = لا يوجد إصلاح تلقائي لهذه المشكلة المكتشفة؛ اتبع وصفها.
act-guest-network-not-restored = لم تُستعد شبكة نظام الضيف: { $error }

# --- Actions: catalog & install ---

act-catalog-downloading = جارٍ تنزيل كتالوج المحركات من GitHub…
act-refreshing-engines = جارٍ تحديث المحركات
act-downloading-index = جارٍ تنزيل فهرس الإصدار
act-catalog-refreshed-log =
    { $count ->
        [zero] حُدّث الكتالوج في الخلفية: لا إصدارات
        [one] حُدّث الكتالوج في الخلفية: إصدار واحد
        [two] حُدّث الكتالوج في الخلفية: إصداران
        [few] حُدّث الكتالوج في الخلفية: { $count } إصدارات
        [many] حُدّث الكتالوج في الخلفية: { $count } إصدارًا
       *[other] حُدّث الكتالوج في الخلفية: { $count } إصدار
    }
act-catalog-refresh-failed-log = فشل تحديث الكتالوج في الخلفية (مع إبقاء النسخة المخزّنة): { $error }
act-engine-selected = اختير المحرك { $id }
act-engine-selected-log = اختير المحرك { $id }
act-stop-vm-engine = أوقف الجهاز الظاهري قبل تغيير إصدار محركه.
act-select-engine-first = اختر محركًا أولًا.
act-no-vm-to-update = لا جهاز ظاهري للتحديث: { $error }
act-vm-now-uses = أصبح الجهاز الظاهري يستخدم { $id }
act-vm-reprovisioned-log = أُعيد تكوين الجهاز الظاهري باستخدام { $id }
act-channel-cached = قناة المحركات: { $channel } (نسخة محلية)
act-select-engine-url = اختر محركًا قبل نسخ رابطه.
act-opened-release = فُتحت صفحة إصدارات GitHub: { $url }
act-no-release-url = لا يملك هذا المحرك رابطًا لصفحة إصدارات GitHub.
act-catalog-loaded =
    { $count ->
        [one] حُمّل إصدار محرك واحد من إصدار GitHub.
        [two] حُمّل إصدارا محرك من إصدار GitHub.
        [few] حُمّلت { $count } إصدارات محرك من إصدار GitHub.
        [many] حُمّل { $count } إصدار محرك من إصدار GitHub.
       *[other] حُمّل { $count } إصدار محرك من إصدار GitHub.
    }
act-catalog-log =
    { $count ->
        [zero] الكتالوج: لا إصدارات
        [one] الكتالوج: إصدار واحد
        [two] الكتالوج: إصداران
        [few] الكتالوج: { $count } إصدارات
        [many] الكتالوج: { $count } إصدارًا
       *[other] الكتالوج: { $count } إصدار
    }
act-offline-cached = دون اتصال — يُعرض الكتالوج المخزّن. { $error }
act-catalog-unavailable = الكتالوج غير متاح: { $error }
act-catalog-refresh-failed = فشل تحديث الكتالوج: { $error }
act-select-engine-install = اختر محركًا قبل تثبيته.
act-downloading-engine = جارٍ تنزيل { $id }…
act-installing-engine = جارٍ تثبيت المحرك
act-downloading = جارٍ تنزيل { $id }
act-remove-installer-failed = تعذّر إزالة المثبّت القديم: { $error }
act-vm-registered-starting = سُجّل الجهاز الظاهري في reims-ctl؛ جارٍ تشغيله…
act-starting-vm = جارٍ تشغيل الجهاز الظاهري
act-restarting-vm = جارٍ إعادة تشغيل الجهاز الظاهري
act-deleting-vm = جارٍ حذف الجهاز الظاهري
act-registering-launching = جارٍ تسجيل QEMU وتشغيله
act-installer-failed-status = فشل المثبّت: { $error }
act-installer-failed = فشل المثبّت
act-installer-prep-failed-log = فشل تجهيز المثبّت: { $error }
act-cancelling-download = جارٍ إلغاء التنزيل…
act-engine-installed-status = نُزّل المحرك وتحقق منه وثُبّت.
act-engine-installed-log = ثُبّت المحرك
act-engine-install-failed = فشل تثبيت المحرك: { $error }
act-engine-install-failed-log = فشل تثبيت المحرك: { $error }
act-engine-installed-title = ثُبّت المحرك
act-engine-install-failed-title = فشل تثبيت المحرك
act-downloading-installer = جارٍ تنزيل مثبّت macOS { $version }…
act-preparing-installer = جارٍ تجهيز مثبّت macOS
act-starting-download = بدء التنزيل…

# --- Actions: VM lifecycle ---

act-vm-saved-log = حُفظ الجهاز الظاهري { $name }: ذاكرة { $ram } ميغابايت، { $vcpus } وحدة افتراضية
act-host-settings-applied-log = طُبّقت إعدادات OpenCore للمضيف تلقائيًا
act-host-settings-failed-log = فشلت إعدادات OpenCore للمضيف: { $error }
act-vm-created-title = أُنشئ الجهاز الظاهري
act-vm-created-desc = { $name } · ذاكرة { $ram } ميغابايت، { $vcpus } وحدة افتراضية
act-vm-not-created-status = لم يُنشأ الجهاز الظاهري: { $error }
act-eject-suspended-first = استأنف حالة الإيقاف المؤقت أو تخلَّ عنها قبل إخراج المثبّت.
act-installer-ejected = أُخرج المثبّت لبدء تشغيل الجهاز الظاهري التالي.
act-installer-ejected-log = أُخرج المثبّت من الجهاز الظاهري
act-eject-failed = تعذّر إخراج المثبّت: { $error }
act-command-rendered = أُنشئ أمر QEMU؛ انظر السجلات.
act-command-failed = فشل الأمر: { $error }
act-vm-started-title = بُدئ الجهاز الظاهري
act-qemu-running-installer = يعمل QEMU مع مثبّت macOS مرفق.
act-vm-resumed-msg = استؤنف الجهاز الظاهري من حالته المحفوظة
act-vm-did-not-start-status = لم يبدأ الجهاز الظاهري: { $error }
act-vm-did-not-start = لم يبدأ الجهاز الظاهري
act-snap-list-failed-log = فشل إنشاء قائمة اللقطات: { $error }
act-suspended-status = أُوقف الجهاز الظاهري مؤقتًا · حُفظ { $size }
act-suspend-failed = فشل الإيقاف المؤقت: { $error }
act-resume-failed = فشل الاستئناف: { $error }
act-compacted-status = ضُغط القرص: استُعيد { $reclaimed } ({ $before } -> { $after })
act-compaction-failed = فشل ضغط القرص: { $error }
act-snap-failed = فشلت اللقطة ({ $verb }): { $error }
act-snap-verb-create = الإنشاء
act-snap-verb-restore = الاستعادة
act-snap-verb-delete = الحذف
act-snap-working-create = جارٍ إنشاء اللقطة
act-snap-working-restore = جارٍ استعادة اللقطة
act-snap-working-delete = جارٍ حذف اللقطة
snap-op-create = أُنشئت اللقطة { $tag }
snap-op-restore = استُعيدت اللقطة { $tag }
snap-op-delete = حُذفت اللقطة { $tag }
act-snap-name-required = اسم اللقطة مطلوب
act-snap-name-too-long = يجب أن يكون اسم اللقطة 64 حرفًا أو أقل
act-snap-name-invalid = يحتوي اسم اللقطة على أحرف غير صالحة
act-arm-created = أُنشئ الجهاز الظاهري arm64؛ انظر السجلات لحالته.
ctl-label-stop = إيقاف الجهاز الظاهري
ctl-label-status = حالة الجهاز الظاهري
ctl-label-arm = الجهاز الظاهري arm64
ctl-label-force-stop = إيقاف قسري للجهاز الظاهري
ctl-success-stop = أُوقف الجهاز الظاهري
ctl-success-status = حالة الجهاز الظاهري
ctl-success-arm = الجهاز الظاهري arm64
ctl-success-force-stop = أُوقف الجهاز الظاهري قسريًا
act-ctl-reply = { $label }: { $reply }
act-ctl-failed = فشل { $label }: { $error }
act-arm-needs-host = تحتاج الأجهزة الظاهرية arm64 إلى Mac بـ arm64 أو جهاز Linux كمضيف.
act-install-engine-first = ثبّت محركًا أولًا.
act-no-arm-ctl = لا تحتوي حزمة هذا المحرك على reims-ctl للأجهزة الظاهرية arm64.
act-creating-arm = جارٍ إنشاء الجهاز الظاهري arm64 بـ reims-ctl…
act-qemu-not-found = لم يُعثر على عملية QEMU بعد؛ تم تخطي ضبط المضيف
act-host-tuning-failed-log = فشل ضبط المضيف: { $error }
act-screen-blank-log = كانت لقطة الشاشة فارغة؛ يُحتفظ بآخر إطار معاينة
act-flag-cleared-log = حُذف ui_booting.flag بعد 3 ثوانٍ
act-flag-not-cleared-log = تعذّر حذف ui_booting.flag: { $error }
act-qemu-stopped-unexpectedly = توقف QEMU بشكل غير متوقع؛ تحتفظ المعاينة بآخر إطار.
act-qemu-gone-log = اختفت عملية QEMU؛ لم يعد الجهاز الظاهري يعمل
act-vm-adopted-log = تم تبنّي الجهاز الظاهري العامل بالفعل

# --- Actions: snapshots / suspend ---

act-no-engine-snapshots = لم يُختر أي محرك للقطات.
act-resume-first-snapshots = استأنف حالة الإيقاف المؤقت أو تخلَّ عنها قبل تعديل اللقطات.
act-stop-vm-snapshots = أوقف الجهاز الظاهري قبل تعديل اللقطات.
act-stop-vm-delete = أوقف الجهاز الظاهري قبل حذفه.
act-resume-first-restart = استأنف حالة الإيقاف المؤقت أو تخلَّ عنها قبل إعادة التشغيل.
act-vm-deleted-log = تم حذف الجهاز الظاهري
act-delete-vm-failed = تعذّر حذف الجهاز الظاهري: { $error }
act-suspend-unsupported = لا يستطيع إصدار هذا المحرك إيقاف نظام الضيف مؤقتًا: فهو لا يعلن دعم vm-suspend.
act-suspend-space = لا توجد مساحة حرة كافية للإيقاف المؤقت: يلزم حوالي { $need } من المساحة الحرة، ومتاح فقط { $free }.
act-suspending-vm = جارٍ إيقاف الجهاز الظاهري مؤقتًا
act-saving-guest-state = جارٍ حفظ حالة نظام الضيف على القرص
act-no-engine-resume = لم يُختر أي محرك لاستئناف الجهاز الظاهري.
act-resuming-vm = جارٍ استئناف الجهاز الظاهري
act-restoring-state = جارٍ استعادة حالة نظام الضيف المحفوظة
act-suspend-discarded = تم التخلي عن حالة الإيقاف المؤقت.
act-suspend-discarded-log = تم التخلي عن حالة الإيقاف المؤقت
act-discard-failed = تعذّر التخلي عن حالة الإيقاف المؤقت: { $error }
act-discard-failed-log = فشل التخلي عن حالة الإيقاف المؤقت: { $error }
act-resume-first-compact = استأنف حالة الإيقاف المؤقت أو تخلَّ عنها قبل ضغط القرص.
act-stop-vm-compact = أوقف الجهاز الظاهري قبل ضغط قرصه.
act-no-engine-compact = لم يُختر أي محرك لضغط القرص.
act-compacting-disk = جارٍ ضغط القرص
act-compacting-desc = إعادة بناء disk.qcow2 دون الكتل المحذوفة
act-resume-first-resize = استأنف حالة الإيقاف المؤقت أو تخلَّ عنها قبل تغيير حجم القرص.
act-stop-vm-resize = أوقف الجهاز الظاهري قبل تغيير حجم قرصه.
act-no-engine-resize = لم يُختر أي محرك لتغيير حجم القرص.
act-resizing-disk = جارٍ تغيير حجم القرص
act-resized-status = غُيّر حجم القرص: { $before } -> { $after }
act-resize-expanded-marked = عُلّم توسيع APFS للضيف كمكتمل.

# --- Actions: bridge ---

act-bridge-stopped-log = توقفت خدمة جسر نظام الضيف
act-bridge-failed-status = فشل جسر نظام الضيف: { $error }
act-bridge-failed-log = فشل جسر نظام الضيف: { $error }
act-clipboard-pushed-log = أُرسلت حافظة المضيف إلى نظام الضيف
act-clipboard-push-failed-log = فشل إرسال الحافظة: { $error }
act-paste-failed-log = فشل اللصق في نظام الضيف: { $error }
act-guest-frontmost-log = التطبيق الأمامي في نظام الضيف: { $app }
act-clipboard-applied-log = تطبيق { $count } بايت من حافظة نظام الضيف
act-guest-agent-reinstall-copied = نُسخ مثبّت وكيل الضيف إلى الحافظة. في نظام الضيف: ركّز على Terminal، والصق (Cmd+V) واضغط Enter — وانقر «السماح» على أي مطالبات أذونات من macOS.
act-guest-agent-reinstall-failed = تعذّر إعداد ملفات وكيل الضيف لإعادة التثبيت: { $error }
act-guest-agent-reinstall-no-port = منفذ الجسر غير صالح — اضبط منفذ جسر رقميًا في الإعدادات ثم أعد المحاولة.
act-drop-copy-failed = تعذّر نسخ الملف المُفلت: { $error }
act-drop-copy-failed-log = فشل نسخ الملف المُفلت: { $error }
act-drop-stage-partial =
    { $count ->
        [one] لم يُسلَّم ملف مُفلت واحد
        [two] لم يُسلَّم ملفان مُفلتان
        [few] لم تُسلَّم { $count } ملفات مُفلتة
        [many] لم يُسلَّم { $count } ملفًا مُفلتًا
       *[other] لم يُسلَّم { $count } ملف مُفلت
    }
act-bridge-port-invalid-log = لم يبدأ جسر نظام الضيف: منفذ الجسر غير صالح
act-bridge-port-agent-stale = ما يزال وكيل الضيف يستخدم المنفذ { $old } حتى تُعاد تثبيت أدوات الضيف
act-bridge-started-log = بدأت خدمة جسر نظام الضيف في عملية المشغّل
act-files-copied =
    { $count ->
        [one] نُسخ ملف واحد إلى ReimsShare/incoming
        [two] نُسخ ملفان إلى ReimsShare/incoming
        [few] نُسخت { $count } ملفات إلى ReimsShare/incoming
        [many] نُسخ { $count } ملفًا إلى ReimsShare/incoming
       *[other] نُسخ { $count } ملف إلى ReimsShare/incoming
    }
act-drop-gone = { $path } لم يعد موجودًا
act-drop-create-folder = لا يمكن إنشاء مجلد الواردة: { $error }
act-drop-read = لا يمكن قراءة { $path }: { $error }
act-drop-create = لا يمكن إنشاء { $path }: { $error }
act-drop-list = لا يمكن سرد { $path }: { $error }
act-drop-list-folder = لا يمكن سرد المجلد المُفلت: { $error }
act-drop-copy = لا يمكن نسخ { $path }: { $error }
act-frontmost-vm-off = ابدأ الجهاز الظاهري أولاً — تذهب الملفات إلى الضيف العامل.
act-frontmost-agent-off = لم يتصل وكيل الضيف بعد — شغّل الإعداد لمرة واحدة في أدوات الضيف.
act-frontmost-clipboard-off = مزامنة ملفات الحافظة معطلة لهذا الجهاز الظاهري — فعّل الملفات في سياسة الحافظة أولاً.
act-frontmost-no-files = لا توجد ملفات في مجلد الواردة بعد — ضع الملفات هناك أو استخدم منتقي الملفات.
act-frontmost-sending = جارٍ إرسال الملفات إلى حافظة الضيف…
act-frontmost-sent =
    { $count ->
        [one] تم إرسال ملف واحد إلى حافظة الضيف
        [two] تم إرسال ملفين إلى حافظة الضيف
        [few] تم إرسال { $count } ملفات إلى حافظة الضيف
        [many] تم إرسال { $count } ملفًا إلى حافظة الضيف
       *[other] تم إرسال { $count } ملف إلى حافظة الضيف
    }
act-frontmost-clip-write-failed = تعذّر وضع الملفات في حافظة هذا الجهاز: { $error }
act-frontmost-paste-failed = تعذّر الضغط على Cmd+V في الضيف: { $error }
act-frontmost-paste-timeout = لم تصل الملفات أبداً إلى حافظة الضيف — تحقق من مزامنة الحافظة، ثم الصق بـ Cmd+V في الضيف بنفسك.
act-frontmost-not-syncable = لا يناسب أي من هذه الملفات حدود حجم حافظة الضيف — أرسل ملفات أصغر بدلاً من ذلك.
act-frontmost-pick-unavailable = لا يتوفر منتقي ملفات على هذا النظام — انسخ الملفات إلى مجلد الواردة بدلاً من ذلك.

# --- Actions: self-update ---

act-update-dismissed-log = تم تجاهل التحديث v{ $version }؛ ويبقى صامتًا
act-update-available-log = يتوفر تحديث: v{ $version }
act-update-check-none-log = فحص التحديثات: لا يوجد إصدار أحدث لهذا النظام
act-update-check-failed-log = فشل فحص التحديثات: { $error }
act-downloading-update-log = جارٍ تنزيل التحديث v{ $version }
act-update-downloaded-log = نُزّل التحديث v{ $version } وتحقق منه: { $path }
act-update-no-candidate = لم يُنتج تنزيل التحديث أي مرشح
act-update-downloaded-status = نُزّل التحديث وتحقق منه.
act-update-cancelled-log = أُلغي تنزيل التحديث
act-update-download-failed-log = فشل تنزيل التحديث: { $error }
act-update-download-failed-status = فشل تنزيل التحديث: { $error }
act-update-staged-log = جُهّز التحديث ({ $script })؛ إعادة التشغيل للتثبيت
act-update-install-failed-status = فشل تثبيت التحديث: { $error }
act-update-install-failed-log = فشل تثبيت التحديث: { $error }
act-autoupdate-on = فحوصات التحديث التلقائية مفعّلة.
act-autoupdate-off = فحوصات التحديث التلقائية معطّلة.
act-autoupdate-not-saved = لم يُحفظ إعداد فحص التحديثات: { $error }
act-update-channel = قناة تحديث المشغّل: { $channel }
act-update-ready-discarded-log = تم تجاهل التحديث الجاهز v{ $version } بعد تبديل القناة
act-engine-update-available-log = تحديث المحرك متاح: { $new } (الحالي: { $current })
act-engine-update-skipped-incompatible-log = تحديث المحرك { $id } تم تخطيه: غير متوافق مع إصدار المشغّل هذا
act-engine-incompatible = المحرك غير متوافق مع هذا المشغّل: { $error }
act-engine-update-check-failed-log = فشل التحقق من كتالوج المحركات: { $error }
act-engine-autoupdate-not-saved = لم تُحفظ اشتراكات تحديث المحرك: { $error }
act-engine-channel-subscribed = تحديثات المحرك من { $channel } مفعّلة.
act-engine-channel-unsubscribed = تحديثات المحرك من { $channel } معطّلة.

# --- Boot ---

boot-settings-recreated-failed = تعذّر إعادة إنشاء settings.toml: { $error }
boot-settings-invalid-backup = كان settings.toml غير صالح؛ حُفظت نسخة احتياطية في { $path }
boot-folder-unavailable = المجلد المحمول غير متاح: { $error }
boot-settings-not-written = تعذّر كتابة settings.toml: { $error }
act-boot-started-log = بدأ Reims Studio باستخدام { $backend }
act-boot-channel-log = قناة المحركات: { $channel }
act-boot-settings-present-log = settings.toml الافتراضي موجود
act-boot-catalog-count-log =
    { $count ->
        [zero] لا إصدارات محرك متاحة محليًا
        [one] إصدار محرك واحد متاح محليًا
        [two] إصدارا محرك متاحان محليًا
        [few] { $count } إصدارات محرك متاحة محليًا
        [many] { $count } إصدار محرك متاحًا محليًا
       *[other] { $count } إصدار محرك متاح محليًا
    }
act-boot-catalog-unavailable-log = الكتالوج المحلي غير متاح: { $error }
act-boot-catalog-loaded = حُمّل كتالوج المحركات المحلي.
act-boot-no-catalog = لا يوجد كتالوج محلي بعد. اختر محركًا للتنزيل.
act-boot-language-log = اللغة: { $tag } (النظام: { $system })
act-boot-pipe-unavailable-log = أنبوب النسخة المفردة غير متاح: قناة التسليم غير مرتبطة (تستمر الأوامر في العمل مباشرة)
act-boot-tray-watcher-absent-log = لم يُعثر على مضيف منطقة إعلامات النظام (StatusNotifierWatcher غائب): ستبقى أيقونة منطقة الإعلامات مخفية حتى يظهر مضيف (مثل إضافة GNOME AppIndicator). إغلاق النافذة سيُصغّرها إلى شريط المهام بدل إخفائها في منطقة الإعلامات.
act-boot-tray-unverified-log = تعذّر التحقق من مضيف منطقة إعلامات النظام عند بدء التشغيل؛ جارٍ المحاولة مجددًا في الخلفية.
act-boot-tray-ready-log = ظهر مضيف منطقة إعلامات النظام؛ أصبحت أيقونة منطقة الإعلامات متاحة الآن.

# --- Progress detail ---

act-progress-downloaded = نُزّل { $done }
act-progress-line = { $pct }% · { $done } / { $total }

# --- Installer worker errors ---

inst-no-engine = لم يُختر أي محرك للمثبّت
inst-cannot-run-util = لا يمكن تشغيل reims-util: { $error }
inst-cannot-read-progress = لا يمكن قراءة تقدّم reims-util
inst-cannot-read-output = لا يمكن قراءة مخرجات reims-util: { $error }
inst-cannot-wait = لا يمكن انتظار reims-util: { $error }
inst-exited = خرج reims-util بـ { $status }
inst-no-image = لم يُنتج reims-util أي صورة مثبّت
inst-no-binary = لا تحتوي حزمة المحرك على الملف التنفيذي reims-util
inst-image-not-found = لم يُعثر على صورة المثبّت: { $path }
inst-convert-cannot = لا يمكن تحويل المثبّت: { $error }
inst-convert-failed = فشل تحويل المثبّت: { $error }
act-vm-start-task-failed = فشلت مهمة بدء الجهاز الظاهري: { $error }
vm-invalid-ram = ذاكرة غير صالحة: { $error }
vm-invalid-disk-size = حجم قرص غير صالح: { $error }
vm-invalid-vcpus = عدد وحدات افتراضية غير صالح: { $error }
vm-resolution-format = يجب أن تكون الدقة بالتنسيق العرض×الارتفاع
vm-invalid-width = عرض غير صالح
vm-invalid-height = ارتفاع غير صالح
vm-no-engine-selected = لم يُختر أي محرك مثبت

# --- Sync worker errors (vm/disk/snapshot/bridge) ---

disk-only-qcow2 = لا يمكن ضغط إلا أقراص qcow2 (التنسيق الموجود: { $format })
disk-unknown-format = تنسيق مجهول
disk-overlay = لا يمكن ضغط قرص مرتبط بصورة أساسية؛ اضغط الجهاز الظاهري الأساسي بدلًا من ذلك
disk-snapshots-first =
    { $count ->
        [one] احذف اللقطة أولًا؛ سيحذفها الضغط
        [two] احذف اللقطتين أولًا؛ سيحذفهما الضغط
        [few] احذف { $count } لقطات أولًا؛ سيحذفها الضغط
        [many] احذف { $count } لقطةً أولًا؛ سيحذفها الضغط
       *[other] احذف { $count } لقطة أولًا؛ سيحذفها الضغط
    }
disk-space = لا توجد مساحة حرة كافية للضغط بأمان: يلزم حوالي { $need } من المساحة الحرة، ومتاح فقط { $free }
disk-img-run = لا يمكن تشغيل qemu-img: { $error }
disk-img-info = فشل qemu-img info: { $error }
disk-convert-run = لا يمكن تشغيل qemu-img convert: { $error }
disk-convert-no-pipe = لم يُرجع qemu-img convert قناة إخراج stdout
disk-convert-output = فشل قراءة مخرجات qemu-img convert: { $error }
disk-convert-wait = فشل qemu-img convert: { $error }
disk-convert-failed = فشل qemu-img convert (الضغط): { $detail }
disk-check-run = لا يمكن تشغيل qemu-img check: { $error }
disk-check-failed = فشلت الصورة المضغوطة في اجتياز فحص سلامتها: { $detail }
disk-aside = لا يمكن نقل القرص الأصلي إلى موضع جانبي: { $error }
disk-install = لا يمكن وضع القرص المضغوط مكانه: { $error }
disk-resize-only-qcow2 = لا يمكن تغيير حجم إلا أقراص qcow2 (التنسيق الموجود: { $format })
disk-resize-overlay = لا يمكن تغيير حجم قرص مرتبط بصورة أساسية؛ غيّر حجم قرص الجهاز الظاهري الأساسي بدلًا من ذلك
disk-resize-shrink = يجب أن يكون الحجم الجديد { $new } أكبر من الحجم الحالي { $current }
disk-resize-too-large = يتجاوز الحجم الجديد الحد الأقصى البالغ 16 TiB
disk-resize-invalid = حجم قرص غير صالح «{ $value }»: المتوقع مثلًا 256G أو +64G
disk-resize-zero = يُبلَّغ عن حجم القرص بصفر؛ لا يمكن تغيير الحجم
disk-resize-run = لا يمكن تشغيل qemu-img resize: { $error }
disk-resize-failed = فشل qemu-img resize: { $detail }
disk-resize-verify = حجم القرص بعد التغيير غير متطابق: المتوقع { $expected }، الموجود { $actual }
disk-import-format = لا يمكن استيراد إلا أقراص vmdk أو raw أو qcow2 (وُجد { $format })
disk-import-raw-device = لا يمكن استيراد جهاز خام؛ أعطِ ملف صورة قرص بدلاً من ذلك
disk-import-backing = لا يمكن استيراد قرص طبقي مرتبط؛ استورد القرص الأساسي بدلاً من ذلك
disk-import-snapshots = احذف اللقطات الداخلية للقرص قبل الاستيراد؛ ينسخ الاستيراد الحالة الحالية فقط
disk-import-source-is-destination = هذا قرص هذا الجهاز الظاهري نفسه (أو ملف داخل مجلده)؛ اختر صورة قرص في مكان آخر
disk-import-donor-running = ينتمي هذا القرص إلى جهاز ظاهري قيد التشغيل؛ أوقفه أولاً أو اختر قرصاً آخر
disk-import-destination-exists = لدى الجهاز الظاهري disk.qcow2 بالفعل؛ سيؤدي الاستيراد إلى الكتابة فوقه
disk-import-missing = لم يُعثر على القرص المصدر: { $path }
disk-import-convert-failed = فشل استيراد القرص: { $detail }
disk-import-check-failed = فشل القرص المستورد في فحص سلامته: { $detail }
disk-import-verify = عدم تطابق حجم القرص المستورد: متوقع { $expected }، وُجد { $actual }
disk-import-install = تعذّر تثبيت القرص المستورد: { $error }
disk-import-cancelled = أُلغي استيراد القرص
img-no-binary = لا تحتوي حزمة المحرك على الملف التنفيذي qemu-img
img-no-disk = لا يملك الجهاز الظاهري الملف disk.qcow2
vm-start-incoming = فشل بدء الجهاز الظاهري الوارد: { $error }
vm-restore-args = فشل استعادة معلمات بدء الجهاز الظاهري: { $error }
vm-kexts-list = لا يمكن سرد kexts نظام الضيف: { $error }
vm-util-opencore-failed = فشل reims-util opencore: { $detail }
vm-firmware-missing = ينقص ملف firmware/{ $name } من حزمة المحرك
vm-disk-create-run = لا يمكن إنشاء قرص النظام: { $error }
vm-disk-create-failed = تعذّر إنشاء قرص النظام: { $detail }
clip-write-failed = فشلت الكتابة في الحافظة عبر الجسر: { $error }
clip-read-failed = فشلت قراءة الحافظة عبر الجسر: { $error }
clip-body-failed = فشل محتوى الحافظة المنقول عبر الجسر: { $error }
clip-network-read-failed = فشلت قراءة الشبكة عبر الجسر: { $error }
clip-network-body-failed = فشل محتوى الشبكة المنقول عبر الجسر: { $error }
snap-op-failed = فشل qemu-img snapshot { $flag }: { $detail }
# VM settings fields: clipboard limits, shared folders, target
# display, verbose boot, MAC address and USB passthrough.
settings-clipboard-limit-text = الحد الأقصى لحجم النص (MiB)
settings-clipboard-limit-image = الحد الأقصى لحجم الصورة (MiB)
settings-clipboard-limit-files = الحد الأقصى لحجم الملفات (MiB)
settings-clipboard-limits-save = حفظ حدود الحجم
settings-clipboard-limits-max = تُتحقق الحدود من نطاقات السياسة المخزنة عند الحفظ (النص حتى { $text } MiB والصور حتى { $image } MiB والملفات حتى { $files } MiB) وتُطبق فورًا.
vm-invalid-clipboard-limit = حد حجم غير صالح للحافظة: { $error }
vm-invalid-clipboard-limit-overflow = حد حجم الحافظة كبير جدًا
settings-shared-id = معرّف المجلد
settings-shared-path = المسار داخل المجلد القابل للنقل
settings-shared-writable = قابل للكتابة للضيف
settings-shared-add = إضافة مجلد
settings-shared-note = المسارات نسبية إلى المجلد القابل للنقل ويجب أن تبقى داخله. تُطبق التغييرات عند بدء التشغيل التالي.
act-vm-shared-saved = حُفظت المجلدات المشتركة — تُطبق عند بدء التشغيل التالي.
act-vm-shared-saved-log = حُفظت المجلدات المشتركة في vm.toml.
act-vm-shared-not-saved = تعذّر حفظ المجلدات المشتركة: { $error }
settings-display-target = شاشة الهدف (اختياري)
settings-display-target-placeholder = الشاشة الرئيسية
settings-display-target-save = حفظ شاشة الهدف
settings-display-target-note = الخالي يتبع الشاشة الرئيسية؛ يُستخدم مع الدقة التلقائية عند بدء التشغيل التالي.
settings-vm-verbose = إقلاع مفصّل
settings-vm-verbose-note = يضيف -v إلى إقلاع الضيف لعرض رسائل الإقلاع الأولى. يُطبق عند بدء التشغيل التالي.
act-vm-verbose-saved = حُفظ إعداد الإقلاع المفصّل — يُطبق عند بدء التشغيل التالي.
act-vm-verbose-saved-log = حُفظ إعداد الإقلاع المفصّل في vm.toml.
act-vm-verbose-not-saved = تعذّر حفظ إعداد الإقلاع المفصّل: { $error }
settings-vm-mac = عنوان MAC
settings-vm-mac-note = ستة أزواج من البايتات السداسية العشرية، على سبيل المثال 52:54:00:11:22:33. يُطبق عند بدء التشغيل التالي.
settings-vm-save-mac = حفظ عنوان MAC
act-vm-mac-saved = حُفظ عنوان MAC — يُطبق عند بدء التشغيل التالي.
act-vm-mac-saved-log = حُفظ عنوان MAC في vm.toml.
act-vm-mac-not-saved = تعذّر حفظ عنوان MAC: { $error }
settings-vm-usb-title = أجهزة USB (تمرير)
settings-vm-usb-none = لا تُمرَّر أجهزة USB.
settings-vm-usb-device = جهاز USB (VID:PID)
settings-vm-usb-add = إضافة جهاز
settings-vm-usb-note = معرفات الشركة المصنعة والمنتج بأربعة أرقام سداسية عشرية لكل منهما، على سبيل المثال 1234:5678. يُطبق عند بدء التشغيل التالي. على Linux، يحتاج QEMU إلى قاعدة udev لفتح الجهاز دون صلاحيات root؛ وعلى Windows، ثبّت UsbDk أو اربط الجهاز بـ WinUSB (على سبيل المثال باستخدام Zadig)، وإلا لن يستطيع QEMU فتحه.
act-vm-usb-saved = حُفظت أجهزة USB — تُطبق عند بدء التشغيل التالي.
act-vm-usb-saved-log = حُفظت أجهزة USB في vm.toml.
act-vm-usb-not-saved = تعذّر حفظ أجهزة USB: { $error }
cfg-disk-extended-l2 = إدخالات L2 موسعة
cfg-disk-extended-l2-tip = وصول أسرع على الأقراص الكبيرة؛ يُطبق عند إنشاء قرص النظام أو ضغطه.
dash-snap-extended-l2 = تفعيل L2 الموسعة عند الضغط
dash-snap-extended-l2-note = يعيد كتابة القرص بإدخالات L2 موسعة عند الضغط.
dash-raw-hint = تُقلع هذه الآلة الافتراضية من قرص مضيف خام: اللقطات والضغط وتغيير الحجم غير متاحة لها.
settings-vm-disk-cache = ذاكرة القرص المؤقتة
cfg-disk-cache-default = الافتراضي
cfg-disk-cache-writeback = كتابة خلفية
cfg-disk-cache-none = بدون
cfg-disk-cache-unsafe = غير آمن
cfg-disk-cache-note = وضع ذاكرة قرص النظام المؤقتة. الوضع غير الآمن يتخطى عمليات التفريغ على المضيف ويمكن أن يفسد نظام ملفات الضيف عند انقطاع الطاقة؛ وهو يتطلب تأكيدًا. قد تتطلب أوضاع الذاكرة المؤقتة محركًا يدعمها.
settings-vm-disk-cache-windows = على Windows مع المحركات الحالية يعمل Default فقط — وتحتاج أوضاع ذاكرة التخزين المؤقت الأخرى إلى محرك يدعم win32-native-aio.
act-vm-disk-cache-saved = حُفظت ذاكرة القرص المؤقتة — تُطبق عند التشغيل التالي.
act-vm-disk-cache-saved-log = حُفظت ذاكرة القرص المؤقتة في vm.toml.
act-vm-disk-cache-not-saved = تعذّر حفظ ذاكرة القرص المؤقتة: { $error }
act-vm-disk-cache-unsafe-warn = تتطلب ذاكرة القرص غير الآمنة تأكيدًا: قد تفسد أعطال المضيف نظام ملفات الضيف.
dash-disk-cache-unsafe-title = استخدام ذاكرة القرص غير الآمنة؟
dash-disk-cache-unsafe-desc = تتخطى الذاكرة غير الآمنة كل عمليات التفريغ على المضيف. عند انقطاع الطاقة قد يفسد نظام ملفات الضيف. استخدمها فقط إذا قبلت هذا الخطر.
dash-disk-cache-unsafe-action = استخدام الذاكرة غير الآمنة
cfg-raw-disk-toggle = تمرير القرص الخام مباشرة
cfg-raw-disk-tip = إقلاع هذه الآلة الافتراضية من قرص مضيف كامل أو قسم غير مُركّب (مثل وحدة APFS من Boot Camp) بدلًا من استيراد صورة. يُستخدم قرص المضيف كما هو.
cfg-raw-disk-path = مسار الجهاز
cfg-raw-disk-path-placeholder = <path>/to/device
cfg-raw-disk-probe = البحث عن أقراص خام
cfg-raw-disk-select = أقراص خام متاحة
cfg-raw-disk-note = لا تُعرض أبدًا أقراص النظام والمحمول ووحدات التخزين المُركّبة وأقسام EFI/MSR/WinRE. يمكن أيضًا كتابة مسار الجهاز يدويًا.
act-raw-disks-found = تم العثور على { $count } مرشح لقرص خام.
act-raw-disks-probe-failed = فشل البحث عن أقراص خام: { $error }
act-raw-disks-probe-failed-log = فشل البحث عن أقراص خام: { $error }
disk-raw-unsupported = لا تملك الأقراص الخام للمضيف صورة qcow2: اللقطات والضغط وتغيير الحجم لا تنطبق.
act-compacted-l2-log = إدخالات L2 الموسعة مفعّلة على القرص المضغوط.

# --- التثبيت التلقائي (Recovery فقط) ---
cfg-autoinstall = تثبيت macOS تلقائيًا في Recovery
cfg-autoinstall-tip = يبدأ Reims Studio تشغيل Recovery ويمسح القرص ويبدأ المثبّت من الطرفية دون اتصال، ثم يسلّم إليك عند مساعد الإعداد لإكماله يدويًا.
cfg-autoinstall-sla = أؤكد شروط ترخيص برامج Apple للتثبيت التلقائي
cfg-autoinstall-sla-tip = مطلوب: يقبل التثبيت التلقائي شروط ترخيص Apple نيابة عنك لتشغيل المثبّت.
cfg-autoinstall-lang = لغة الضيف (Recovery)
cfg-autoinstall-lang-tip = وسم اللغة المختار في Recovery (الافتراضي en-US). تستخدم الكتابة إلى الضيف دائمًا تخطيط لوحة المفاتيح الأمريكي، لذا قد يُكتب نص التثبيت بلغة أخرى بأخطاء.
cfg-provision = إنشاء حساب الضيف دون اتصال
cfg-provision-tip = ينشئ Reims Studio صورة إعداد لمرة واحدة تنشئ حساب الضيف أثناء التثبيت ثم تمسحها. لا تُحفظ كلمة المرور أبدًا.
cfg-provision-note = يُنشأ الحساب دون اتصال قبل مساعد الإعداد؛ وهنا تختار اسمه وكلمة المرور.
cfg-provision-full-name = الاسم الكامل
cfg-provision-full-name-placeholder = مثال: Alex Smith
cfg-provision-account = اسم الحساب
cfg-provision-account-placeholder = مثال: alex (أحرف صغيرة)
cfg-provision-password = كلمة المرور
cfg-provision-password-placeholder = كلمة مرور الضيف (4 أحرف على الأقل)
cfg-provision-appearance = المظهر
cfg-provision-appearance-auto = تلقائي
cfg-provision-appearance-light = فاتح
cfg-provision-appearance-dark = داكن
cfg-provision-appearance-tip = المظهر الذي يطبّقه نص الإعداد عند إنشاء الحساب.
cfg-provision-sla = أؤكد شروط ترخيص برامج Apple لإنشاء الحساب دون اتصال
cfg-provision-sla-tip = مطلوب: إنشاء الحساب دون اتصال يتم بموجب شروط ترخيص Apple المقبولة هنا.
dash-autoinstall-eyebrow = التثبيت التلقائي
dash-autoinstall-title = التثبيت التلقائي (Recovery)
dash-autoinstall-not-configured = التثبيت التلقائي غير مفعّل لهذه الآلة الافتراضية. فعّله أعلاه (أو في معالج الإعداد) واقبل شروط الترخيص.
dash-autoinstall-not-started = لم يبدأ بعد.
dash-autoinstall-stage-label = المرحلة
dash-autoinstall-updated-label = تم التحديث
dash-autoinstall-pause-reason = متوقف مؤقتًا: { $reason }
dash-autoinstall-start = بدء التثبيت
dash-autoinstall-pause = إيقاف مؤقت
dash-autoinstall-resume = استئناف
dash-autoinstall-stop = إيقاف
dash-autoinstall-status-idle = خامل
dash-autoinstall-status-running = يعمل
dash-autoinstall-status-paused = متوقف مؤقتًا
dash-autoinstall-status-completed = اكتمل
dash-autoinstall-status-failed = فشل
dash-autoinstall-status-stopped = متوقف
act-autoinstall-started = بدأ التثبيت التلقائي.
act-autoinstall-started-log = بدأ عامل التثبيت التلقائي لـ { $name }.
act-autoinstall-paused = التثبيت التلقائي متوقف مؤقتًا.
act-autoinstall-resumed = استؤنف التثبيت التلقائي.
act-autoinstall-stopped = طُلب إيقاف التثبيت التلقائي.
act-autoinstall-no-config = التثبيت التلقائي غير مفعّل لهذه الآلة الافتراضية.
act-autoinstall-sla-required = اقبل أولًا شروط ترخيص Apple للتثبيت التلقائي.
act-autoinstall-vm-stopped = ابدأ الآلة الافتراضية أولًا: يتحكم التثبيت التلقائي في الضيف العامل.
act-autoinstall-no-worker = لا يعمل أي عامل تثبيت تلقائي.
act-autoinstall-saved = حُفظت إعدادات التثبيت التلقائي.
act-autoinstall-saved-log = حُفظت إعدادات التثبيت التلقائي.
act-autoinstall-not-saved = لم تُحفظ إعدادات التثبيت التلقائي: { $error }
act-autoinstall-already-running = التثبيت التلقائي يعمل بالفعل.
act-autoinstall-no-engine = لم يُختر أي محرك للتثبيت التلقائي.
act-autoinstall-suspended = استأنف الآلة الافتراضية المعلّقة أو تجاهلها قبل التثبيت التلقائي.
finding-data-paths-stale-warning = ما تزال بعض ملفات التسجيل تشير إلى مجلد البيانات السابق ({ $count } من الملفات متأثرة). تؤدي إعادة تشغيل التطبيق إلى إصلاحها تلقائيًا، أو نفّذ: reims-studio --cli data migrate --repair-only
finding-data-migrate-incomplete-warning = يحمل مجلد البيانات هذا علامة ترحيل غير مكتمل. لم تنتهِ عملية ترحيل إلى هذا المجلد؛ استأنفها أو احذف المجلد.
act-guest-window-fullscreen-unsupported = ملء الشاشة غير مدعوم في هذه الجلسة (على سبيل المثال، جلسة Wayland الأصلية لا تعرض نافذة لملء الشاشة)
act-guest-window-borderless-unsupported = تعذّر تطبيق وضع بلا حدود في هذه الجلسة (رفضت المنصة إعادة تنسيق نافذة الضيف)
act-boot-data-repaired-log = أُصلحت مسارات مجلد البيانات عند بدء التشغيل ({ $count } من الملفات).
act-boot-data-repair-failed-log = تم تخطي إصلاح مسارات مجلد البيانات: { $error }
act-boot-migration-incomplete-log = يحمل هذا المجلد علامة ترحيل غير مكتمل؛ لم تنتهِ عملية ترحيل إليه. ما يزال المجلد مستخدمًا كمجلد بيانات.
set-data-eyebrow = مجلد البيانات
set-data-title = موقع مجلد البيانات
set-data-meta = الجذر المحمول
set-data-current = المجلد الحالي: { $path }
set-data-vms = مجلدات الآلات الافتراضية في مجلد البيانات هذا: { $count }
set-data-note = ينسخ النقل مجلد البيانات المحمول بالكامل (المحركات والآلات الافتراضية وذواكر التخزين المؤقت والإعدادات) إلى الموقع الجديد ويصلح المسارات المطلقة المخزنة هناك. لا يُحذف شيء من المجلد الحالي ما لم تطلب ذلك أدناه.
set-data-dest-label = مجلد جديد
set-data-dest-placeholder = مسار مجلد البيانات الجديد
set-data-browse = تصفح…
set-data-move = نقل مجلد البيانات…
set-data-running = جارٍ النقل… نُسخ { $done } من { $total }.
set-data-cancel = إلغاء النقل
set-data-delete-old = حذف بيانات المجلد القديم بعد نجاح النقل
set-data-delete-old-note = معطّل افتراضيًا. عند تفعيله، يبقي المجلد الحالي على الملف التنفيذي فقط؛ تُحذف بياناته بعد التحقق من النقل. لا يستطيع هذا البناء حذف الملف التنفيذي العامل.
set-data-delete-old-confirm = حذف بيانات المجلد القديم بعد النقل؟ يتم التحقق من النسخة في المجلد الجديد أولًا؛ ستُحذف الآلات الافتراضية وإعدادات هذا المجلد.
set-data-delete-old-yes = حذف البيانات القديمة
set-data-delete-old-no = الاحتفاظ بالبيانات القديمة
set-data-done = اكتمل النقل. أغلق Reims Studio وشغّله من المجلد الجديد ({ $path }) للمتابعة هناك.
set-data-done-cleaned = حُذفت بيانات المجلد القديم.
set-data-done-warnings = تحذيرات أثناء النقل: { $count }. راجع السجل.
act-data-migrate-no-dest = اختر مجلد وجهة أولًا.
act-data-migrate-vm-running = أوقف الآلة الافتراضية العاملة قبل نقل مجلد البيانات.
act-data-migrate-started-log = بدأ ترحيل مجلد البيانات: { $src } → { $dst }
act-data-migrate-done-log = انتهى ترحيل مجلد البيانات: نُسخ { $files } من الملفات ({ $bytes } بايت) إلى { $dst }.
act-data-migrate-failed = فشل نقل مجلد البيانات: { $error }
act-data-migrate-failed-log = فشل ترحيل مجلد البيانات: { $error }
act-data-migrate-cancelled = تم إلغاء نقل مجلد البيانات. تحتفظ الوجهة بعلامة الترحيل غير المكتمل ويمكن استئنافها.
act-data-migrate-cancelled-log = تم إلغاء ترحيل مجلد البيانات.
act-data-migrate-cancelling = جارٍ إلغاء نقل مجلد البيانات…
# Guest tools switch (per VM)
cfg-guest-tools = أدوات الضيف
cfg-guest-tools-tip = تثبّت وكيل الحافظة والأدوات المساعدة في الضيف وتبقيها محدّثة. أوقفها لإيقاف الأتمتة؛ الملفات المثبّتة مسبقًا تبقى.
settings-vm-guest-tools = أدوات الضيف
settings-vm-guest-tools-note = مفعّلة افتراضيًا. عند الإيقاف لا تُقدَّم الأدوات ولا تحديثاتها؛ ولا يُزال شيء من الضيف. يُطبَّق عند التشغيل التالي.
act-vm-guest-tools-saved = حُفظ إعداد أدوات الضيف — يُطبَّق عند التشغيل التالي.
act-vm-guest-tools-saved-log = حُفظ إعداد أدوات الضيف في vm.toml.
act-vm-guest-tools-not-saved = لم يُحفظ إعداد أدوات الضيف: { $error }
dash-guest-tools-off = أدوات الضيف متوقفة
dash-guest-tools-off-hint = لا تُقدَّم أدوات أو تحديثات لهذه الآلة. الوكيل المثبّت في الضيف يظل يعمل؛ أعد تفعيل أدوات الضيف لإدارته.
act-guest-agent-reinstall-disabled = أدوات الضيف متوقفة لهذه الآلة؛ فعّلها قبل إعادة تثبيت الوكيل.
act-bridge-folder-tools-overlap-log = المجلد المشترك { $id } يتداخل مع دليل guest-tools ولم يُوصَل: لا يجوز أن يتمكن الضيف أبدًا من استبدال الأدوات التي يشغّلها.

act-stream-failed = فشلت جلسة Stream: { $error }
act-stream-waiting-login = في انتظار تسجيل الدخول إلى macOS: بدّل إلى وضع Mac وسجّل الدخول
act-stream-suspend-refused = التعليق غير متاح أثناء نشاط جلسة Stream. أوقف الجهاز الافتراضي أولاً.
# --- Host integration ---

set-host-integration-eyebrow = تكامل النظام
set-host-integration-title = تغييرات جانب النظام
set-host-integration-meta = تغييرات مسجّلة خارج المجلد المحمول
set-host-integration-note = تُسجَّل تغييرات جانب النظام التي يجريها Reims Studio (التشغيل التلقائي والصلاحيات وما شابه) في host-mutations.json حتى لا يزيل التنظيف إلا ما أنشأه هذا المشغّل.
set-host-integration-refresh = تحديث
set-host-integration-loading = جارٍ فحص تكامل النظام المسجّل…
set-host-integration-empty = لا توجد تغييرات تكامل مع النظام مسجّلة.
set-host-integration-summary = قابل للإزالة: { $removable }؛ متجاوز: { $skipped }.
set-host-integration-cleanup-action = تنظيف تكامل النظام
set-host-integration-running = جارٍ تنظيف تكامل النظام…
set-host-integration-confirm-note = هل تريد إزالة تغييرات جانب النظام المسجّلة أدناه؟ لا تُزال إلا الإدخالات المملوكة للبيان؛ لا يمكن التراجع عن هذا الإجراء. أوقف الأجهزة الافتراضية قيد التشغيل قبل التنظيف.
set-host-integration-confirm-cancel = إلغاء
set-host-integration-confirm-apply = إزالة التغييرات المسجّلة
set-host-integration-report = اكتمل التنظيف: أُزيل { $removed }، كان غائبًا { $already_absent }، تم تجاوز { $skipped }، فشل { $failed }.
set-host-integration-report-failed = تعذّر إزالة بعض الإدخالات. راجع السجل للتفاصيل.
set-host-integration-status-applied = مُطبَّق
set-host-integration-status-present = موجود
set-host-integration-status-missing = مفقود
set-host-integration-status-stale = قديم
set-host-integration-status-failed = فشل
set-host-integration-error = فشل فحص تكامل النظام: { $error }
act-host-integration-load-failed = تعذّر تحميل تكامل النظام: { $error }
act-host-integration-load-failed-log = تعذّر تحميل تكامل النظام: { $error }
act-host-integration-clean-failed = فشل تنظيف تكامل النظام: { $error }
act-host-integration-clean-failed-log = فشل تنظيف تكامل النظام: { $error }
act-host-integration-nothing = لا يوجد ما يمكن تنظيفه.
act-host-integration-cleaned = تم تنظيف تكامل النظام: أُزيل { $removed }، تم تجاوز { $skipped }، كان غائبًا { $already_absent }.
act-host-integration-cleaned-with-failures = اكتمل تنظيف تكامل النظام مع أخطاء: أُزيل { $removed }، تم تجاوز { $skipped }، فشل { $failed }.
act-host-integration-cleaned-log = تم تنظيف تكامل النظام: أُزيل { $removed }، تم تجاوز { $skipped }، كان غائبًا { $already_absent }
# --- Apps page and Stream views ---
page-apps = التطبيقات
apps-title = مكتبة التطبيقات
apps-subtitle = ثبّت التطبيقات وافتحها في هذه الآلة الافتراضية.
apps-refresh = تحديث
apps-refresh-tooltip = إعادة تحميل قائمة التطبيقات من الضيف
apps-install = تثبيت…
apps-install-tooltip = تثبيت ملف .dmg أو .pkg أو حزمة .app في الضيف
apps-install-title = تثبيت تطبيق
apps-install-busy = هناك مهمة تطبيق أخرى قيد التنفيذ. أعد المحاولة بعد انتهائها.
apps-install-not-connected = تم اختيار { $file }، لكن تثبيت التطبيقات في الضيف غير متصل بعد. لم يُرسل شيء إلى الآلة الافتراضية.
apps-refresh-not-connected = إعادة تحميل التطبيقات من الضيف غير متصلة بعد.
apps-refresh-failed = تعذّر تحديث التطبيقات: { $error }
apps-actions-not-connected = يتوفر فتح التطبيقات وإدارتها بعد اتصال خدمة تطبيقات الضيف.
apps-count =
    { $count ->
        [zero] { $count } تطبيق
        [one] { $count } تطبيق
        [two] { $count } تطبيقان
        [few] { $count } تطبيقات
        [many] { $count } تطبيقًا
       *[other] { $count } تطبيق
    }
apps-search-placeholder = البحث في التطبيقات
apps-search-empty = لا توجد تطبيقات تطابق «{ $query }».
apps-search-clear = مسح البحث
apps-empty-title = لم يتم العثور على تطبيقات
apps-empty-body = لم يتم العثور على تطبيقات في /Applications أو ~/Applications. ثبّت تطبيقًا بزر «تثبيت…» أو تحقق من تحديث أدوات الضيف.
apps-loading = جارٍ تحميل التطبيقات من الضيف…
apps-badge-running = قيد التشغيل
apps-badge-installing = جارٍ التثبيت…
apps-badge-failed = فشل
apps-action-open = فتح
apps-action-show = إظهار
apps-action-uninstall = إزالة…
apps-tile-window-count =
    { $count ->
        [zero] { $count } نافذة
        [one] { $count } نافذة
        [two] { $count } نافذتان
        [few] { $count } نوافذ
        [many] { $count } نافذة
       *[other] { $count } نافذة
    }
apps-tile-installing-name = جارٍ تثبيت { $name }…
apps-tile-removing-name = جارٍ إزالة { $name }…
apps-error-inline = { $error }
apps-dismiss-error = إغلاق
apps-view-label = العرض
apps-view-window-tooltip = استخدام نافذة المحرك الكلاسيكية لعرض شاشة macOS
apps-view-app-windows-tooltip = تظهر كل نافذة تطبيق ضيف كنافذة مستقلة على المضيف
apps-view-mac-mode-tooltip = عرض سطح مكتب macOS كاملًا في نافذة واحدة
apps-gate-no-capability-title = هذا المحرك لا يدعم نوافذ التطبيقات
apps-gate-no-capability-body = حزمة المحرك المثبتة لا تعلن قدرة window-stream. ثبّت محركًا أحدث لاستخدام App windows.
apps-gate-open-engine = فتح المحركات
apps-gate-start-stream-title = البدء في Stream
apps-gate-start-stream-body = تستخدم هذه الآلة الافتراضية ملف Window. بدؤها في Stream يتيح App windows ويحفظ Stream كعرض مفضل.
apps-gate-start-stream = البدء في Stream
apps-gate-needs-stream-title = يحتاج App windows إلى ملف العرض Stream
apps-gate-needs-stream-body = هذه الآلة الافتراضية تعمل بملف Window. التبديل إلى Stream يعيد تشغيل الآلة الافتراضية.
apps-gate-switch-stream = التبديل إلى Stream…
apps-gate-vm-stopped-title = الآلة الافتراضية ليست قيد التشغيل
apps-gate-vm-stopped-body = ابدأ الآلة الافتراضية في Stream لفتح التطبيقات وإدارتها.
apps-gate-session-title = App windows غير متصل
apps-gate-session-body = هذه الآلة الافتراضية تعمل دون جلسة نوافذ تطبيقات. أعد تشغيلها لربط جلسة.
apps-gate-login-title = بانتظار تسجيل الدخول إلى macOS
apps-gate-login-body = يحتاج App windows إلى مستخدم macOS مسجّل الدخول، وهذه الآلة على شاشة تسجيل الدخول. انتقل إلى Mac mode لتسجيل الدخول مرة واحدة أو فعّل تسجيل الدخول التلقائي.
apps-gate-login-auto-note = تفعيل التجهيز تسجيل الدخول التلقائي؛ لهذه الآلة سجّل الدخول مرة واحدة في Mac mode.
apps-gate-stream-failed-title = تدفق العرض غير متصل
apps-gate-stream-failed-body = أعد تشغيل الآلة الافتراضية لبدء تدفق العرض مرة أخرى.
apps-gate-agent-title = وكيل الضيف لا يستجيب
apps-gate-agent-body = تأكد من اكتمال إقلاع الآلة الافتراضية وتفعيل أدوات الضيف وتحديث وكيل الضيف، ثم اضغط تحديث.
apps-gate-paused-note = الآلة الافتراضية متوقفة مؤقتًا. فتح تطبيق أو الضغط على تحديث يوقظها.
apps-gate-mac-mode-note = أنت في Mac mode. انتقل إلى App windows لرؤية كل تطبيق كنافذة مضيف منفصلة.
view-profile-label = ملف العرض
view-profile-window = Window
view-profile-stream = Stream
view-preferred-label = العرض المفضل عند البدء
view-preferred-window = Window
view-preferred-app-windows = App windows
view-preferred-mac-mode = Mac mode
view-pref-saved = تم حفظ العرض المفضل
view-pref-saved-log = تم حفظ العرض المفضل في vm.toml: { $mode }
view-preferred-note-running = تم الحفظ. سيُطبَّق ملف العرض الجديد في المرة القادمة التي تبدأ فيها الآلة الافتراضية.
view-preferred-restart-now = إعادة التشغيل الآن…
view-restart-required = أعد تشغيل الآلة الافتراضية لتطبيق ملف العرض الجديد.
view-switch-restart-title = إعادة التشغيل لتبديل ملف العرض؟
view-switch-restart-body = التبديل بين Window و Stream يعيد تشغيل الآلة الافتراضية. تُغلق التطبيقات قيد التشغيل. يبقى القرص والملفات.
view-switch-restart-to-stream = إعادة التشغيل في Stream
view-switch-restart-to-window = إعادة التشغيل في Window
view-mode-switched-app-windows = تم التبديل إلى App windows
view-mode-switched-mac-mode = تم التبديل إلى Mac mode
stream-status-session = جلسة App windows
stream-status-stopped = متوقف
stream-status-connecting = جارٍ الاتصال…
stream-status-connected = متصل
stream-status-paused = متوقف مؤقتًا
stream-status-paused-idle = متوقف مؤقتًا (خمول)
stream-status-waking = جارٍ الاستيقاظ…
stream-status-hibernating = جارٍ الإسبات…
stream-status-hibernated = في الإسبات
stream-status-reconnecting = جارٍ إعادة الاتصال…
stream-status-stale-windows = قائمة النوافذ قديمة
stream-status-waiting-login = بانتظار تسجيل الدخول إلى macOS
stream-status-failed = فشل تدفق العرض
stream-status-stopping = جارٍ الإيقاف…
stream-status-fps = { $fps } إطار/ث
stream-status-windows =
    { $count ->
        [zero] { $count } نافذة
        [one] { $count } نافذة
        [two] { $count } نافذتان
        [few] { $count } نوافذ
        [many] { $count } نافذة
       *[other] { $count } نافذة
    }
stream-step-starting = جارٍ بدء الآلة الافتراضية…
stream-step-connecting = جارٍ الاتصال بتدفق العرض…
stream-step-syncing = بانتظار الإطار الأول…
stream-step-hibernating = جارٍ حفظ ذاكرة الآلة الافتراضية على القرص…
stream-step-resuming = جارٍ استعادة ذاكرة الآلة الافتراضية…
stream-step-waiting-login = بانتظار تسجيل الدخول إلى macOS…
stream-status-manual-pause = إيقاف مؤقت الآن
stream-status-resume = استئناف
stream-pause-tooltip = إيقاف الضيف مؤقتًا عبر QMP stop؛ يستيقظ عند الإدخال
stream-retry = إعادة المحاولة
stream-switch-mac-login = التبديل إلى Mac mode
stream-capability-supported = مدعومة
stream-capability-absent = غير مدعومة
stream-notice-no-aqua-session = macOS على شاشة تسجيل الدخول. يحتاج App windows إلى مستخدم مسجّل الدخول؛ انتقل إلى Mac mode لتسجيل الدخول أو فعّل تسجيل الدخول التلقائي.
stream-notice-aqua-session-ready = تم تسجيل الدخول؛ نوافذ التطبيقات متاحة
stream-notice-paused-idle = تم إيقاف الآلة الافتراضية مؤقتًا بعد خمول دون نوافذ تطبيقات.
stream-notice-reconnecting = فُقد تدفق العرض؛ جارٍ إعادة الاتصال…
stream-notice-reconnected = تمت إعادة اتصال تدفق العرض
stream-notice-windows-stale = توقف الضيف عن إرسال قائمة نوافذه.
stream-notice-windows-fresh = قائمة النوافذ تُحدَّث مجددًا.
stream-notice-hibernating = جارٍ إسبات الآلة الافتراضية…
stream-notice-hibernated = الآلة الافتراضية في الإسبات
stream-notice-wake-by-input = انقر على نافذة تطبيق لإيقاظ الآلة الافتراضية.
stream-notice-resumed = تم استئناف الآلة الافتراضية
power-paused-idle-hint = متوقف مؤقتًا بعد { $minutes } دقيقة دون نوافذ تطبيقات
stream-error-no-capability = لا يستطيع هذا المحرك تشغيل ملف Stream (قدرة window-stream غير متوفرة).
stream-error-vnc-auth = تعذّر على تدفق العرض المصادقة مع الآلة الافتراضية.
stream-error-vnc-protocol = فشل بروتوكول تدفق العرض.
stream-error-vnc-connect = تعذّر الاتصال بتدفق عرض الآلة الافتراضية.
stream-error-qmp = فشل الاتصال بمراقب الآلة الافتراضية.
stream-error-engine-start = تعذّر بدء الآلة الافتراضية في وضع Stream.
stream-error-timeout = لم يصبح تدفق العرض جاهزًا في الوقت المحدد.
stream-error-notice = تدفق نوافذ التطبيقات: { $error }
set-stream-eyebrow = العرض
set-stream-title = App windows
set-stream-no-vm = أنشئ آلة افتراضية لتحرير إعدادات نوافذ التطبيقات.
set-stream-headless-res = الحد الأقصى لدقة headless
set-stream-headless-res-note = الحد الأعلى لعرض macOS في Stream. الدقات الأعلى تستهلك معالجًا وذاكرة أكثر. يُطبَّق عند البدء التالي.
set-stream-headless-res-option = { $width } × { $height }
set-stream-capability = قدرة المحرك window-stream: { $state }
act-stream-saved = تم حفظ إعدادات نوافذ التطبيقات
act-stream-saved-log = تم حفظ إعدادات نوافذ التطبيقات في vm.toml.
act-stream-save-failed = لم يتم حفظ إعدادات نوافذ التطبيقات: { $error }
set-power-eyebrow = الخمول والطاقة
set-power-title = الطاقة
set-power-idle-pause = الإيقاف المؤقت عند الخمول
set-power-idle-pause-note = يوقف الضيف مؤقتًا عند عدم وجود نوافذ تطبيقات مفتوحة أو إدخال أو مهام تطبيقات نشطة. يُطبَّق في عرض App windows فقط.
set-power-delay = الإيقاف المؤقت بعد
set-power-delay-option = { $minutes } دقيقة
set-power-wake = الاستيقاظ عند الإدخال
set-power-wake-note = النقر أو الكتابة في نافذة تطبيق يستأنف الآلة المتوقفة مؤقتًا. هذا مفعّل دائمًا.
set-power-scope-note = الإيقاف المؤقت عند الخمول يُطبَّق في عرض App windows فقط؛ Mac mode لا يوقف تلقائيًا أبدًا.
set-power-saved = تم حفظ إعدادات الطاقة
set-power-saved-log = تم حفظ إعدادات الطاقة في vm.toml.
set-power-save-failed = لم يتم حفظ إعدادات الطاقة: { $error }
act-host-integration-cleaned-with-failures-log = اكتمل تنظيف تكامل النظام مع أخطاء: أُزيل { $removed }، تم تجاوز { $skipped }، فشل { $failed }
tray-state-attention = مطلوب إجراء
stream-launch-needs-stream-profile = تعمل هذه الآلة الافتراضية بملف تعريف Window. بدّل إلى Stream لفتح التطبيقات في نوافذ المضيف.
stream-launch-app-failed = تعذّر فتح { $target }: { $error }
stream-launch-app-not-found = لم يتم العثور على التطبيق في الضيف: { $target }
stream-launch-app-not-wired = سيتم ربط فتح { $target } بسجل التطبيقات.
stream-launch-vm-not-found = لم يتم العثور على آلة افتراضية باسم { $vm }.
stream-launch-hibernated = { $vm } في وضع السبات. استأنفها أو تخلَّ عن حالتها المحفوظة في Reims Studio قبل فتح التطبيقات.
stream-launch-vm-start-failed = تعذّر تشغيل { $vm } في Stream: { $error }
stream-launch-timeout = لم تصبح الآلة الافتراضية جاهزة للتطبيقات في الوقت المحدد.
stream-launch-busy = هناك عمليات فتح تطبيقات كثيرة في قائمة الانتظار. حاول مرة أخرى بعد قليل.
stream-launch-invalid-target = معرّف تطبيق أو مسار .app غير صالح: { $target }
tray-notify-launch-failed-title = Reims Studio
tray-notify-launch-failed-body = { $error }
tray-notify-stream-profile-title = نوافذ التطبيقات تحتاج إلى Stream
tray-notify-stream-profile-body = { $vm } تعمل بملف تعريف Window. افتح Reims Studio لتبديلها.
tray-notify-no-capability-title = نوافذ التطبيقات تحتاج إلى محرك أحدث
tray-notify-no-capability-body = لا يستطيع هذا المحرك تشغيل ملف تعريف العرض Stream (ميزة window-stream مفقودة).
tray-notify-login-required-title = سجّل الدخول إلى macOS
tray-notify-login-required-body = { $vm } تنتظر على شاشة تسجيل الدخول في macOS. افتح Reims Studio وبدّل إلى Mac mode لتسجيل الدخول.
apps-toast-refreshed = تم تحديث قائمة التطبيقات
apps-toast-installed = تم تثبيت { $app }
apps-toast-uninstalled = تمت إزالة { $app }
apps-toast-launched = تم فتح { $app }
apps-toast-install-started = جارٍ تثبيت { $name }…
apps-toast-uninstall-started = جارٍ إزالة { $app }…
apps-installer-staged-log = تم تجهيز المثبّت في share/.apps-inbox لـ { $name } ({ $bytes } بايت)
apps-installer-cleanup-failed-log = تعذّر حذف مجلد تجهيز المثبّت { $dir }: { $error }
apps-install-body = تُنسخ الملفات إلى المجلد المشترك للضيف، وتُثبَّت داخل الضيف، ثم تُحذف من المجلد المشترك بعد ذلك.
apps-install-from-file = اختيار ملف ‎.dmg أو ‎.pkg…
apps-install-from-bundle = اختيار حزمة ‎.app…
apps-install-pkg-note = تشغيل مثبّت ‎.pkg يشغّل مثبّت Apple بصلاحيات المسؤول داخل الضيف عبر مساعد الحزم. افعل ذلك فقط للحزم الموثوقة.
apps-install-pkg-helper-off = تثبيت حزم ‎.pkg يحتاج إلى مساعد حزم الضيف. فعّله أولاً في الإعدادات ← App windows.
apps-goto-pkg-helper = التفعيل في الإعدادات
apps-install-dmg-note = تُثبَّت صور الأقراص وحزم ‎.app كمستخدم الضيف دون صلاحيات المسؤول؛ تُركَّب الصورة للقراءة فقط وتُفصل دائماً بعد ذلك.
apps-install-start = تثبيت
apps-uninstall-confirm-title = إزالة { $app }؟
apps-uninstall-confirm = ستُنقل { $app } إلى سلة المهملات داخل الضيف. تبقى بيانات المستخدم في ‎~/Library كما هي.
apps-uninstall-confirm-action = إزالة
apps-tile-pkg-wait = جارٍ التثبيت بصلاحيات المسؤول داخل الضيف…
apps-action-open-tooltip = تشغيل { $app } في الضيف
apps-action-show-tooltip = إحضار نافذة { $app } إلى المقدمة
apps-action-uninstall-tooltip = نقل { $app } إلى سلة المهملات في الضيف
apps-updated-now = حُدِّث الآن
apps-last-refresh = حُدِّث { $time }
apps-error-unsupported-arch = هذا التطبيق يدعم { $arch } فقط؛ والضيف { $guest_arch } ولا يمكنه تشغيله.
apps-error-invalid-path = رُفض ملف المثبّت لأن مساره غير آمن.
apps-error-invalid-bundle = لا يحتوي الملف على حزمة ‎.app صالحة.
apps-error-not-found = لم يُعثر على التطبيق في الضيف.
apps-error-already-exists = يوجد تطبيق بالاسم نفسه مثبّت بالفعل في الضيف.
apps-error-not-managed = لا يمكن إزالة هنا إلا التطبيقات المثبّتة عبر Reims Studio.
apps-error-hash-mismatch = تغيّر ملف المثبّت بعد تجهيزه للضيف. حاول مرة أخرى.
apps-error-needs-elevation = تحتاج هذه العملية إلى صلاحيات المسؤول عبر مساعد حزم الضيف. فعّله في الإعدادات ← App windows أو تحقق من الأذونات في الضيف.
apps-error-needs-accessibility = يحتاج وكيل الضيف إلى إذن إمكانية الوصول في الضيف للتحكم في تلك النافذة.
apps-error-no-aqua-session = لا يوجد مستخدم مسجّل الدخول إلى macOS في الضيف. بدّل إلى Mac mode لتسجيل الدخول أو فعّل تسجيل الدخول التلقائي.
apps-error-timeout = انتهت مهلة العملية في الضيف.
apps-error-busy = الضيف مشغول بعملية أخرى. حاول مرة أخرى بعد قليل.
apps-error-too-large = الملف كبير جداً للتثبيت أو تجاوزت النتيجة حد الحجم.
apps-error-unsupported = وكيل الضيف هذا لا يدعم تلك العملية. حدّث أدوات الضيف في الضيف.
apps-error-failed = فشلت العملية في الضيف: { $error }
set-stream-pkg-helper = السماح بتثبيت ‎.pkg بصلاحيات المسؤول في الضيف
set-stream-pkg-helper-note = يشغّل مثبّت Apple فقط لملفات ‎.pkg المجهّزة في صندوق الضيف المشترك، عبر المساعد الضيق داخل خادم guest-tools الجذري. يتطلب أدوات ضيف حديثة. معطّل افتراضياً.
set-stream-pkg-helper-status-on = مساعد الحزم نشط
set-stream-pkg-helper-status-off = مساعد الحزم معطّل
set-stream-pkg-helper-outdated = أدوات الضيف قديمة جداً لمساعد الحزم. أعد تثبيت أدوات الضيف في الآلة أولاً.
shortcuts-eyebrow = تكامل المضيف
shortcuts-title = الاختصارات وأنواع الملفات
shortcuts-meta = اختصارات التطبيقات وأنواع المثبتات على هذا الكمبيوتر
shortcuts-note = تفتح الاختصارات التطبيقات في الآلة الافتراضية عبر Reims Studio. تُسجَّل الاختصارات وأنواع الملفات في host-mutations.json حتى يزيل التنظيف فقط ما أنشأه المشغّل.
shortcuts-unavailable = اختصارات المضيف غير متاحة على هذا النظام.
shortcuts-loading = جارٍ فحص اختصارات المضيف:
shortcuts-busy = جارٍ تحديث اختصارات المضيف:
shortcuts-failed = فشل اختصارات المضيف: { $error }
shortcuts-nothing = لا توجد اختصارات مضيف لإزالتها.
shortcuts-status-none = لا توجد اختصارات مضيف
shortcuts-status-active = { $count } نشط
shortcuts-status-needs-repair = يحتاج إلى إصلاح
shortcuts-status-failed = فشل
shortcuts-state-off = غير منشأ
shortcuts-state-active = نشط
shortcuts-state-repair = يحتاج إلى إصلاح
shortcuts-state-conflict = تعارض
shortcuts-state-failed = فشل
shortcuts-state-unsupported = غير متاح
shortcuts-windows-start = اختصارات قائمة ابدأ للتطبيقات المثبتة
shortcuts-windows-start-note = ينشئ اختصاراً في قائمة ابدأ لكل تطبيق مثبت يفتحه في Reims Studio.
shortcuts-windows-filetypes = ربط .dmg و .pkg بـ Reims Studio
shortcuts-windows-filetypes-note = النقر المزدوج على صورة قرص أو حزمة يفتحها في Reims Studio لهذه الآلة (المستخدم الحالي فقط).
shortcuts-windows-appverb = إضافة "Install in Reims Studio" لمجلدات .app
shortcuts-windows-appverb-note = إن .app مجلد وليس امتداد ملف: يضيف أمراً في قائمة السياق الكلاسيكية للمستكشف ويطابق فقط المجلدات التي ينتهي اسمها بـ .app. يُسجَّل مع ارتباطات .dmg و .pkg.
shortcuts-linux-desktop = إدخالات سطح المكتب للتطبيقات المثبتة
shortcuts-linux-desktop-note = يكتب إدخال .desktop واحداً لكل تطبيق مثبت يفتحه في Reims Studio.
shortcuts-linux-mime = فتح ملفات .dmg و .pkg بـ Reims Studio
shortcuts-linux-mime-note = يسجّل أنواع MIME الخاصة بـ XDG والمعالجات الافتراضية؛ يُرفض إذا كان هناك معالج آخر محدد. يتطلب xdg-mime و update-mime-database.
shortcuts-linux-launcher-note = عند التشغيل كـ AppImage أو من غلاف Nix، تشير الاختصارات إلى ذلك الملف بدلاً من الملف التنفيذي الداخلي.
shortcuts-per-app-title = اختصارات التطبيقات في { $vm }
shortcuts-per-app-empty = لا توجد تطبيقات مسجلة لهذه الآلة بعد. حدّث صفحة التطبيقات بعد التثبيت.
shortcuts-per-app-not-installed = غير مثبت في هذه الآلة
shortcuts-per-app-create = إنشاء اختصار
shortcuts-per-app-remove = إزالة
shortcuts-repair = إصلاح الاختصارات
shortcuts-remove = إزالة كل الاختصارات
shortcuts-remove-title = إزالة اختصارات المضيف؟
shortcuts-remove-body = ستزال اختصارات قائمة ابدأ وإدخالات سطح المكتب وارتباطات الملفات وأوامر قائمة السياق التي أنشأها Reims Studio. لن يُمَس أي شيء أنشأته تطبيقات أخرى.
shortcuts-remove-confirm = إزالة الاختصارات
shortcuts-applied = تم تحديث اختصارات المضيف: { $count } نشط.
shortcuts-removed = تمت إزالة اختصارات وإدخالات المضيف: { $count }.
shortcuts-repair-done = تم إصلاح اختصارات المضيف.
shortcuts-saved-log = اختصارات المضيف: { $message }
stream-install-invalid = مثبت غير صالح: { $target }
stream-install-failed = تعذّر تثبيت { $target }: { $error }

dash-snap-compress = ضغط المجموعات (zstd)
dash-snap-compress-note = يعيد كتابة المجموعات بضغط zstd؛ لمرة واحدة فقط ولا يُحفظ.
act-compacted-status-compressed = تم ضغط القرص (بضغط zstd): تم تحرير { $reclaimed } ({ $before } -> { $after })
act-compacted-compressed-log = تم تفعيل ضغط المجموعات zstd على القرص المضغوط.
dash-snap-trim = استعادة المساحة الحرة في macOS
dash-snap-trim-hint = يزيل المساحة الحرة داخل الضيف قيد التشغيل. أوقف الآلة الافتراضية ثم اضغط القرص لإعادة المساحة إلى المضيف.
dash-snap-trim-busy = جارٍ تحرير المساحة في الضيف...
dash-snap-trim-unavailable = خدمة تطبيقات الضيف غير متصلة بعد.
dash-snap-trim-last = آخر تنظيف: تم تحرير { $trimmed } ({ $free } حر قبل ذلك، { $volume })
dash-snap-trim-last-unsupported = آخر تنظيف: لا يمكن تنظيف { $volume } ({ $free } حر)
disk-trim-not-running = شغّل الآلة الافتراضية قبل تحرير المساحة في الضيف.
disk-trim-no-service = خدمة تطبيقات الضيف غير متصلة؛ انتظر جسر الضيف ثم أعد المحاولة.
disk-trim-busy = هناك عملية تنظيف للضيف قيد التنفيذ بالفعل.
disk-trim-done = تم تحرير { $trimmed } في الضيف على { $volume } ({ $free } حر قبل التنظيف). أوقف الآلة الافتراضية واضغط القرص لإعادة المساحة إلى المضيف.
disk-trim-done-log = تنظيف الضيف: تم تحرير { $trimmed } على { $volume } (الطريقة { $method }، { $free } حر قبل التنظيف)
disk-trim-not-apfs = { $volume } ليس مجلد APFS؛ التنظيف مدعوم على APFS فقط.
disk-trim-unsupported = مجلد الضيف { $volume } لا يدعم trim؛ لا يمكن استعادة المساحة عبر trimspace.
disk-trim-failed = فشل تنظيف الضيف: { $error }
disk-trim-failed-log = فشل تنظيف الضيف: { $error }
vms-remove-installer = إزالة صورة المثبّت...
dash-remove-installer-title = إزالة صورة المثبّت؟
dash-remove-installer-desc = سيؤدي هذا إلى حذف installer.img وتحرير { $size }. إعادة تثبيت macOS لاحقاً ستحتاج إلى صورة المثبّت مرة أخرى.
dash-remove-installer-action = إزالة صورة المثبّت
act-remove-installer-missing = لا توجد صورة مثبّت لإزالتها.
act-remove-installer-running = أوقف الآلة الافتراضية قبل إزالة صورة المثبّت.
act-remove-installer-suspended = استأنف أو تجاهل حالة التعليق قبل إزالة صورة المثبّت التي حُفظت معها.
act-remove-installer-detach-failed = تعذّر فصل المثبّت: { $error }
act-remove-installer-image-failed = تعذّر إزالة صورة المثبّت: { $error }
act-remove-installer-failed-log = فشلت إزالة صورة المثبّت: { $error }
act-remove-installer-done = تمت إزالة installer.img وتحرير { $size }.
act-remove-installer-already = تمت إزالة صورة المثبّت بالفعل.
act-remove-installer-done-log = تمت إزالة صورة المثبّت من { $path } (تحرير { $size })
