<p align="center">
  <picture>
    <source
      media="(prefers-color-scheme: dark)"
      srcset="../assets/moli-browser-banner-dark.jpg"
    />
    <source
      media="(prefers-color-scheme: light)"
      srcset="../assets/moli-browser-banner.jpg"
    />
    <img
      src="../assets/moli-browser-banner.jpg"
      alt="متصفح Moli مفتوح المصدر لوكلاء الذكاء الاصطناعي. بنية الصفحة أولًا، والبكسلات عند الطلب."
      width="1086"
    />
  </picture>
</p>

<h1 align="center">Moli</h1>

<p align="center">
  <a href="../README.md">English</a> |
  <a href="README.zh-CN.md">简体中文</a> |
  <a href="README.ja.md">日本語</a> |
  <a href="README.de.md">Deutsch</a> |
  <a href="README.fr.md">Français</a> |
  <a href="README.es.md">Español</a> |
  <a href="README.ko.md">한국어</a> |
  <strong>العربية</strong>
</p>

<p align="center">
  <a href="https://discord.gg/4eXGtdWWnq">
    <img src="https://img.shields.io/badge/Discord-Join%20Community-5865F2?style=for-the-badge&amp;logo=discord&amp;logoColor=white" alt="انضم إلينا على Discord" height="32" />
  </a>
  <a href="../assets/moli-feedback-wechat-group.png">
    <img src="https://img.shields.io/badge/WeChat-Join%20Community-078442?style=for-the-badge&amp;logo=wechat&amp;logoColor=white" alt="انضم إلى مجموعة WeChat (رمز QR)" height="32" />
  </a>
</p>

<p align="center">
  <a href="https://www.producthunt.com/products/lexmount-browser?launch=moli-by-lexmount" target="_blank" rel="noopener noreferrer">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://api.producthunt.com/widgets/embed-image/v1/top-post-badge.svg?post_id=moli-by-lexmount&amp;period=daily&amp;theme=dark" />
      <img src="https://api.producthunt.com/widgets/embed-image/v1/top-post-badge.svg?post_id=moli-by-lexmount&amp;period=daily&amp;theme=light" alt="Moli by Lexmount - #1 Product of the Day | Product Hunt" width="250" height="54" />
    </picture>
  </a>
  <a href="https://trendshift.io/repositories/128243?utm_source=trendshift-badge&amp;utm_medium=badge&amp;utm_campaign=badge-trendshift-128243" target="_blank" rel="noopener noreferrer">
    <img src="https://trendshift.io/api/badge/trendshift/repositories/128243/daily" alt="lexmount%2Fmoli | Trendshift" width="250" height="55" />
  </a>
  <a href="https://trendshift.io/repositories/128243?utm_source=trendshift-badge&amp;utm_medium=badge&amp;utm_campaign=badge-trendshift-128243" target="_blank" rel="noopener noreferrer">
    <img src="https://trendshift.io/api/badge/trendshift/repositories/128243/weekly?language=Rust" alt="lexmount%2Fmoli | Trendshift" width="250" height="55" />
  </a>
</p>

<div dir="rtl">

صُمّم متصفح Moli لوكلاء الذكاء الاصطناعي، وهو جاهز لبيئات الإنتاج.
يعمل بلا واجهة رسومية (headless browser) ويوفّر بيئة تشغيل متكاملة باستهلاك منخفض
للموارد، إذ لا يحسب تخطيط الصفحة (layout) ولا يرسمها إلا عند الحاجة.

يتيح Moli لوكيلك البحث في الويب وجلب الصفحات واستخراج محتواها وأتمتة التصفّح.

يعمل Moli على Linux وmacOS وWindows. ويمكنك استخدامه من سطر الأوامر (CLI)
أو عبر CDP أو WebDriver Classic أو WebDriver BiDi.

## البدء السريع

أرسل إلى وكيلك الطلب التالي.

```text
ثبّت المهارات من https://github.com/lexmount/moli/tree/main/skills
واتّبع تعليماتها لتنزيل أحدث نسخة جاهزة للتشغيل من Moli وتثبيتها.
ثم استخدم moli-webfetch لجلب https://example.com واعرض لي النتيجة.
```

### التثبيت المباشر

على Linux أو macOS، نفّذ الأمر التالي في الطرفية.

<div dir="ltr">

```sh
curl --proto '=https' --tlsv1.2 -fsSL \
  https://github.com/lexmount/moli/releases/latest/download/moli-installer.sh | sh
```

</div>

على Windows، استخدم PowerShell.

<div dir="ltr">

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://github.com/lexmount/moli/releases/latest/download/moli-installer.ps1 | iex"
```

</div>

## عروض توضيحية

<p align="center">
  <a href="../assets/moli-game.jpg">
    <img
      src="../assets/moli-game.jpg"
      alt="لعبة HTML5 يعرضها Moli أثناء فحصها في Chrome DevTools"
      width="1200"
    />
  </a>
</p>

<p align="center">
  <sub>لعبة HTML5 يعرضها Moli أثناء فحصها مباشرةً في Chrome DevTools.</sub>
</p>

<p align="center">
  <a href="../assets/moli-devtools-rust-lang.jpg">
    <img
      src="../assets/moli-devtools-rust-lang.jpg"
      alt="موقع rust-lang.org كما يعرضه Moli أثناء فحصه في Chrome DevTools"
      width="1200"
    />
  </a>
</p>

<p align="center">
  <sub>يعرض Moli موقع rust-lang.org، ويمكنك فحص شجرة DOM وأنماط CSS ومواضع العناصر وأبعادها مباشرةً في Chrome DevTools.</sub>
</p>

## الاستخدام من سطر الأوامر

### استخراج محتوى صفحة

استخرج محتوى الصفحة بصيغة Markdown وفق معيار Moli الافتراضي لاكتمال التحميل.

<div dir="ltr">

```bash
moli fetch \
  --dump markdown \
  --wait done \
  https://example.com
```

</div>

أو اطلب شجرة دلالية موجزة يسهل على النماذج معالجتها.

<div dir="ltr">

```bash
moli fetch \
  --dump semantic_tree_text \
  --wait-selector body \
  https://example.com
```

</div>

فعّل التخطيط عند الطلب لحفظ الجزء الظاهر من الصفحة أو الصفحة كاملةً
بصيغة PNG، أو لتصدير المستند إلى ملف PDF مقسّم إلى صفحات.

<div dir="ltr">

```bash
moli fetch --layout --dump screenshot https://example.com > page.png
moli fetch --layout --dump screenshot_full https://example.com > full-page.png
moli fetch --layout --dump pdf https://example.com > page.pdf
```

</div>

للتفاعل مع الصفحة قبل تصديرها، استخدم <span dir="ltr">`--eval`</span> أو <span dir="ltr">`--eval-file`</span> مع <span dir="ltr">`--dump`</span>.
ينفّذ Moli التعبير حين تصبح الصفحة جاهزة، وينتظر اكتمال الوعود (Promises)
ويتابع أي تنقّل معلّق قبل التصدير. ويهمل القيمة المعادة من دون
تحويلها إلى صيغة تسلسلية (serialization). وإذا وقع استثناء، يفشل الأمر ولا تُصدَّر الصفحة.

<div dir="ltr">

```bash
moli fetch --eval 'document.querySelector("button.show-details").click()' \
  --dump markdown https://example.com
```

</div>

يقتصر التفاعل على ما تحدّده في التعبير. وحين تُغفل <span dir="ltr">`--dump`</span>، يطبع <span dir="ltr">`--eval`</span> قيمة التعبير كالمعتاد.

يعرض `fetch --help` جميع الخيارات، ومنها صيغ الإخراج وشروط انتظار التحميل أو الاستجابة
وملفات التعريف (profiles) وإعدادات الخادم الوسيط (proxy) وسياسات الموارد والتتبّع.

### تشغيل خادم الأتمتة

<div dir="ltr">

```bash
# Moli كخادم أتمتة للمهام التي تعتمد أساسًا على DOM
moli serve

# تفعيل حساب مواضع العناصر وأبعادها، والإدخال بالإحداثيات، والتقاط الشاشة وبثّها
moli serve --layout

# جلب الموارد الاختيارية أيضًا، من صور وخطوط وصوت وفيديو ووسائط ومسارات نصية
moli serve --layout --resource
```

</div>

تدعم نقطة اتصال واحدة بروتوكولات CDP وWebDriver Classic وWebDriver BiDi.
ويمكن ربط Playwright بها مباشرةً عبر CDP.

<div dir="ltr">

```js
import { chromium } from "playwright";

const browser = await chromium.connectOverCDP("http://127.0.0.1:9222");
const context = browser.contexts()[0];
const page = context.pages()[0] ?? await context.newPage();

await page.goto("https://example.com");
console.log(await page.locator("body").innerText());

await browser.close();
```

</div>

تتيح [ساحة تجارب WebMCP](../moli-playground/webmcp/README.md) سرد أدوات WebMCP الأصلية
لأيّ موقع واستدعاءها من سطر الأوامر، مع أمثلة على الحجز والمطاعم وطلب البيتزا.

## لماذا تختار Moli؟

يجمع Moli بين ثلاث مزايا أساسية لمهام الوكلاء.

- **تكامل الوظائف** — متصفح واحد بلا واجهة رسومية ينفّذ JavaScript ويدعم DOM وCSS
  والشبكات والتخزين والتخطيط ولقطات الشاشة وبروتوكولات الأتمتة القياسية.
- **السرعة** — تعتمد معظم مهام الأتمتة على بنية الصفحة وحدها، فتتخطّى مرحلتي التخطيط والرسم (paint) كليًا.
- **الاقتصاد في الموارد** — يحسب Moli التخطيط ويولّد البكسلات عند الطلب فقط،
  فيستغني عن حفظ صورة كاملة للصفحة وتحديثها باستمرار.

يتّخذ Moli من شجرة DOM الأصلية والأنماط الحالية مرجعًا وحيدًا لحالة الصفحة،
ولا يلجأ إلى التخطيط أو الرسم البرمجي إلا حين تتطلّب العملية ذلك.

| طلب الوكيل | ما يفعله Moli |
| --- | --- |
| استخراج HTML أو Markdown، أو الاستعلام عن DOM، أو تنفيذ JavaScript، أو فحص الشبكة والتخزين | يقرأ حالة المتصفح مباشرةً من دون تخطيط أو رسم |
| قراءة حدود عنصر، أو تحديد العنصر عند نقطة معيّنة (hit testing)، أو إرسال أحداث إدخال بالإحداثيات | يحسب التخطيط مرة واحدة ويحتفظ بأحدث شجرة تخطيط مجمّدة فقط |
| التقاط صورة للشاشة | يعيد بناء التخطيط من DOM والأنماط الحالية، ويستبدل الشجرة المجمّدة، ويرسم إطارًا جديدًا، ثم يحرّر بيانات الرسم |
| طلب إطار من بثّ الشاشة (screencast) | يقارن مؤشرات الحالة المرئية فقط. إن لم تتغيّر، فلا يرسل شيئًا. وإن تغيّرت، أعاد بناء التخطيط وأرسل إطارًا جديدًا واحدًا |

<p align="center">
  <a href="../assets/moli_ondemand_rendering_flow.svg">
    <img
      src="../assets/moli_ondemand_rendering_flow.svg"
      alt="يعتمد Moli على DOM افتراضيًا، ويعيد حساب التخطيط ورسم الصفحة عند الطلب فقط"
      width="680"
    />
  </a>
</p>

يضمّ Moli محرّك V8 ويدعم CSS والتخطيط وتشكيل النصوص (text shaping)
وتحديد العناصر بالإحداثيات والرسم البرمجي. يكمن الفرق في *توقيت* تنفيذ العمليات
المرئية و*مدة الاحتفاظ* بنتائجها. يناسب هذا النهج الزحف على الويب ووكلاء التصفّح
ومسارات استرجاع المعلومات وبيئات التقييم ومهام التعلّم المعزّز.

## القدرات الحالية

- **بيئة تشغيل متكاملة للويب** — يحلّل Moli محتوى HTML أثناء وصوله، ويستخدم شجرة DOM أصلية
  وينفّذ JavaScript بمحرّك V8. ويدعم الوحدات والمؤقّتات والمهام الدقيقة (microtasks)
  والأحداث والإطارات المضمّنة وعمّال الويب (Web Workers) وتتالي قواعد CSS،
  إلى جانب Fetch وXHR وWebSocket وملفات تعريف الارتباط وWebCrypto.
  ولكل ملف تعريف مساحة تخزين مستقلة (localStorage وIndexedDB وOPFS).
- **استخراج المحتوى** — تُنتج أداة سطر الأوامر HTML وMarkdown وJSON وأشجارًا نصية دلالية.
  ويمكنها إدراج محتوى الإطارات المضمّنة (iframes) عند تحويل الصفحة إلى تمثيل نصي (serialization)،
  وانتظار وجود عنصر يطابق محدّدًا أو تحقّق شرط برمجي أو وصول استجابة، وتتبّع نشاط الشبكة.
- **ملف تنفيذي واحد للأتمتة** — تتشارك بروتوكولات CDP وWebDriver Classic وWebDriver BiDi
  النواة ومُجدوِل المهام، فلا حاجة إلى تثبيت ChromeDriver أو geckodriver أو متصفح منفصل.
- **عرض مرئي عند الطلب** — يفعّل <span dir="ltr">`--layout`</span> بناء شجرة الصناديق كاملةً وتخطيطها عبر Taffy
  وتخطيط النصوص عبر Parley. ويستند تحديد العناصر ومعالجة الإدخال إلى هذا التخطيط.
  ويمكن التقاط صور لمنطقة العرض وبثّ الشاشة في DevTools بمعدّل إطارات منخفض،
  وتتولّى وحدة المعالجة المركزية رسم الإطارات.
- **خيارات التشغيل** — يمكنك ضبط ملفات التعريف وملفات تعريف الارتباط وذاكرة HTTP المؤقتة
  والخوادم الوسيطة وفئات الموارد وحدود الاتصالات ومُهل الانتظار، وحظر الاتصال المباشر
  بعناوين IP الخاصة وتغيير معرّف المتصفح (User-Agent) وتفعيل سجلات التشخيص وفحص الشبكة.

## علاقة Moli بشركة Lexmount

تطوّر Lexmount متصفح Moli المفتوح المصدر الذي يعمل بلا واجهة رسومية.
وتوفّر خدمة Lexmount Browser المبنيّة عليه بيئة التشغيل السحابية المُدارة
ومستوى التحكّم (control plane).

**يمكنك استخدام Moli بكامل مزاياه من دون Lexmount Browser.**

## التحكّم في استهلاك الموارد

تظلّ العمليات المكلفة معطّلة افتراضيًا إلى أن تفعّلها صراحةً.

| الوضع أو الخيار | السلوك |
| --- | --- |
| الافتراضي | يُرجع `LayoutPolicy::Mock` قيمًا حتمية للمواضع والأبعاد بصيغة متوافقة، من دون تخطيط فعلي أو رسم |
| <span dir="ltr">`--layout`</span> | يتيح `LayoutPolicy::Lazy` التخطيط الفعلي وحساب المواضع والأبعاد وتحديد العناصر والإدخال بالإحداثيات والتقاط الشاشة وبثّها |
| <span dir="ltr">`--realtime`</span> | يُحدّث `LayoutPolicy::Realtime` مواضع العناصر وأبعادها مع تغيّر المستند ويعيد استخدام نتائج التخطيط الصالحة |
| <span dir="ltr">`--resource`</span> | يجلب جميع فئات الموارد المرئية والوسائط الاختيارية |
| <span dir="ltr">`--image`، `--font`، `--audio`، `--video`، `--media`، `--text-track`</span> | يفعّل كل خيار فئة واحدة من الموارد الاختيارية |
| <span dir="ltr">`--profile-dir`، `--http-cache-dir`، `--cookie`</span> | تحدّد البيانات التي تُحفظ بين الجلسات بحسب حاجة المهمة |

في وضع التخطيط عند الطلب، يحسب Moli التخطيط عند أول استعلام عن موضع عنصر أو أبعاده.
وتظلّ النتيجة متاحة للاستعلامات اللاحقة إلى أن تطلب تحديثًا صريحًا، كالتقاط صورة للشاشة.

أمّا التخطيط الآني (Realtime) فيحدّث المواضع والأبعاد كلّما تغيّر المستند،
ويعيد استخدام ما يظلّ صالحًا من النتائج السابقة.
وعند بثّ الشاشة، يستخدم Moli معرّفًا للحالة المرئية لتخطّي الإطارات التي لم تتغيّر مدخلاتها.

## البنية المعمارية

نواة Moli مستقلة عن Chromium. كُتبت بلغة Rust ولها قواعدها الخاصة لملكية البيانات
ودورة حياتها. وتعتمد على المكوّنات التالية.

- نقل البيانات عبر الشبكة وإدارة الطلبات المتزامنة عبر `libcurl`
- تحليل HTML باستخدام `html5ever`
- تنفيذ JavaScript بمحرّك V8 عبر `rusty_v8`
- مطابقة المحدّدات وتطبيق قواعد التتالي وحساب الأنماط عبر Servo/Stylo
- تخطيط الصناديق والنصوص عبر Taffy وParley
- التصيير البرمجي عبر AnyRender/Vello CPU ومكتبات معالجة الصور في Rust

تستمدّ كل جولة تخطيط مدخلاتها من شجرة DOM الأصلية ومن Stylo.
في وضع التخطيط عند الطلب، تُحرَّر شجرة العمل بعد كل جولة. وفي الوضع الآني، يحتفظ المستند
بالشجرة ويخزّن نتائج الحسابات العددية مؤقتًا لإعادة استخدامها في التحديثات الجزئية.

لكلّ نسخة منشورة من تخطيط الشاشة شجرة `FrozenLayoutTree` مستقلة عن DOM.
تضمّ مواضع الصناديق وأجزائها وأبعادها، وتخطيطات SVG المحسوبة، وتخطيطات CSS
المضمّنة في عناصر `foreignObject` ضمن SVG. وتُستخدم هذه الشجرة في التمرير
وتحديد العناصر بالإحداثيات والاستعلام عن مواضعها وأبعادها، وتستند إليها المراقِبات (observers).

عند التقاط صورة، يجمع Moli موارد الرسم اللازمة في `PaintSnapshot`.
ويمكنه في الوضع الآني الاحتفاظ بمدخلات الرسم لإعادة رسم النسخة الحالية.

## قياس الأداء

تقيس هذه الاختبارات أداء Moli على مواقع فعلية ومع أدوات الأتمتة.
وتشمل مقارنة سلوكه بسلوك Chromium واختبارات WPT ومجموعة كبيرة من اختبارات الانحدار عبر nextest.

| المحور | الاختبارات | Moli |
| --- | --- | --- |
| [الزحف على الويب وجلب الصفحات](#الزحف-على-الويب-وجلب-الصفحات) | زحف إلى 192 عنوان URL، واختبار Web Fetch على 430 مهمة في مواقع فعلية و545 صفحة محفوظة | 103 صفحات مفيدة (<span dir="ltr">53.6%</span>). تصدّر Moli المتصفحات الخمسة بنسبة نجاح <span dir="ltr">89.8%</span> ودرجة استخراج <span dir="ltr">39.27%</span> |
| [أتمتة المتصفح](#أتمتة-المتصفح) | 1,308 مهام قابلة للمقارنة في Lexbench-Headless-Browser | نسبة نجاح <span dir="ltr">81.9%</span> مقابل <span dir="ltr">99.8%</span> لمتصفح Chrome |
| [استهلاك الموارد](#استهلاك-الموارد) | 557 مهمة أكملتها المحرّكات المحلية الأربعة، ومثال على جولة عمل لوكيل | مقارنةً بمتصفح Chrome، بلغ وقت المعالج <span dir="ltr">15%</span> وذروة استهلاك الذاكرة <span dir="ltr">13%</span> |
| [معايير الويب](#معايير-الويب) | اختبارات WPT مختارة | اجتاز 1.612 مليون اختبار |

### الزحف على الويب وجلب الصفحات

#### اختبار الزحف إلى مواقع عامة متنوّعة

يشمل الاختبار 192 عنوان URL متاحًا للعامة على مواقع صينية وعالمية كبرى.
يُشترط للنجاح ظهور محتوى مفيد بعد تنفيذ JavaScript. فلا يكفي ردّ HTTP 200 وحده،
وتُستبعد صفحات التحقّق وشاشات تسجيل الدخول والاستجابات الفارغة
والتطبيقات التي لا يظهر منها سوى الهيكل.

| المتصفح | الصفحات المفيدة | نسبة النجاح | الزمن الوسيط | وسيط RSS |
| --- | ---: | ---: | ---: | ---: |
| **Moli** | **103** | **53.6%** | <span dir="ltr">**1.43 s**</span> | <span dir="ltr">**73 MiB**</span> |
| Chrome Headless | 101 | 52.6% | <span dir="ltr">1.43 s</span> | <span dir="ltr">773 MiB</span> |
| Lightpanda | 85 | 44.3% | <span dir="ltr">0.97 s</span> | <span dir="ltr">40 MiB</span> |
| Obscura | 57 | 29.7% | <span dir="ltr">1.30 s</span> | <span dir="ltr">39 MiB</span> |

#### Web Fetch

نقارن Moli بأربعة متصفحات أخرى على مواقع فعلية وصفحات محفوظة.
انقر على أحد العنوانين للتبديل بين الرسمين. يبيّن كل صفّ نتيجة Moli باللون الأخضر
ونطاق نتائج المتصفحات الأخرى.
اقرأ [التقرير الكامل](https://browser.lexmount.com/blog/webfetch-benchmark)
أو أعد الاختبار باستخدام [Webstone](https://github.com/lexmount/webstone)
وفق [دليل التشغيل](https://github.com/lexmount/webstone/blob/main/src/harness/web_fetch/README.md).

<details name="web-fetch-chart" open>
<summary><strong>مواقع فعلية · LexBench-Web-Fetch، 430 مهمة</strong></summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/webfetch-live-dark.svg">
  <img alt="نتائج 430 مهمة على مواقع فعلية. اجتاز Moli 386/430 مهمة (89.8%)، وChromium 234، وLightpanda 228، وObscura 223، وKitesurf 192. على المواقع التي تكافح الروبوتات، حقّق Moli 88/100 مقابل 37 لأفضل منافسيه. وعلى المواقع الشائعة، حقّق 91 مقابل 58، وعلى الديناميكية 90 مقابل 58، وعلى الثابتة 97 مقابل 99 لمتصفح Chromium. وفي المستندات والوسائط حقّق 20/30 مقابل 17 لأفضل منافسيه." src="../assets/webfetch-live-light.svg" width="100%">
</picture>

لاجتياز المهمة، يجب الوصول إلى الموقع واستخراج المحتوى الصحيح
([مجموعة البيانات، إصدار v1.0.0](https://huggingface.co/datasets/Lexmount/LexBench-Web-Fetch/tree/v1.0.0)).

<details>
<summary>النتائج التفصيلية</summary>

| المتصفح | الإجمالي | ثابتة (من 100) | محميّة من الروبوتات (من 100) | شائعة (من 100) | ديناميكية (من 100) | مستندات ووسائط (من 30) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Moli | **386/430 · 89.8%** | 97 | **88** | **91** | **90** | **20** |
| Chromium | 234/430 · 54.4% | **99** | 5 | 58 | 58 | 14 |
| Lightpanda | 228/430 · 53.0% | 92 | 37 | 38 | 44 | 17 |
| Obscura | 223/430 · 51.9% | 94 | 16 | 53 | 43 | 17 |
| Kitesurf | 192/430 · 44.7% | 90 | 10 | 40 | 41 | 11 |

تبيّن الخلايا عدد المهام الناجحة. ويشمل العمود الأخير محتوى المستندات وملفات الوسائط
المباشرة والوسائط المضمّنة في الصفحات.

</details>

</details>

<details name="web-fetch-chart">
<summary><strong>صفحات محفوظة · WebMainBench، 545 صفحة</strong></summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/webmainbench-dark.svg">
  <img alt="جودة استخراج المحتوى من 545 صفحة محفوظة. بلغت الدرجة الإجمالية لمتصفح Moli 39.27%، وLightpanda 35.00%، وKitesurf 33.43%، وObscura 31.03%، وChromium 27.02%. في استخراج الشيفرة، حقّق Moli 91.06% مقابل 84.71% لأفضل منافسيه. وتفوّق عليه منافسون في استخراج النصوص والصيغ الرياضية ومحتوى الجداول وبنيتها." src="../assets/webmainbench-light.svg" width="100%">
</picture>

نقارن المحتوى الرئيسي المستخرَج بما حدّده المراجعون يدويًا في
[مجموعة البيانات](https://github.com/lexmount/WebMainBench/tree/lex-main)، من دون الاتصال بالمواقع.

<details>
<summary>النتائج التفصيلية</summary>

| المتصفح | صفحات بمحتوى مُستخرَج | الإجمالي | النص | الشيفرة | الصيغ الرياضية | محتوى الجداول | بنية الجداول |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Moli | 545/545 | **39.27%** | 40.73% | **91.06%** | 28.20% | 22.62% | 13.75% |
| Lightpanda | 545/545 | 35.00% | 41.52% | 84.71% | 12.97% | 21.81% | **14.00%** |
| Obscura | 543/545 | 31.03% | **41.88%** | 81.82% | **31.39%** | 0.03% | 0.00% |
| Chromium | 545/545 | 27.02% | 39.40% | 35.86% | 21.12% | **25.01%** | 13.73% |
| Kitesurf | 524/545 | 33.43% | 36.99% | 80.70% | 19.32% | 18.25% | 11.87% |

يحصي العمود الثاني الصفحات التي استُخرج منها محتوى Markdown غير فارغ ضمن المهلة،
بعد استبعاد صفحات الخطأ. ويقيس عمود «النص» جودة استخراج النص.

</details>

</details>

### أتمتة المتصفح

#### أداء Moli في Lexbench-Headless-Browser

تضمّ مجموعة [Lexbench-Headless-Browser](https://github.com/lexmount/Lexbench-Headless-Browser)
1,928 مهمة تختبر CDP مباشرةً وسلوك واجهات منصة الويب و13 أداة أتمتة بإصدارات
محدّدة، منها Playwright وPuppeteer وSelenium. ولأنّ Kitesurf لا يتاح إلا عبر نقطة اتصال بعيدة،
يعرض الرسم 1,308 مهام قابلة للمقارنة اختيرت وفق القواعد نفسها لجميع المتصفحات.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/lexbench-five-engine-caliber-b-dark.jpg">
  <img alt="نسب نجاح خمسة متصفحات بلا واجهة رسومية في 1,308 مهام قابلة للمقارنة. حقّق Chrome 99.8%، وMoli 81.9%، وKitesurf 62.1%، وLightpanda 53.3%، وObscura 44.9%." src="../assets/lexbench-five-engine-caliber-b-light.jpg" width="100%">
</picture>

**أنجز Moli 0.1.1 بنجاح 1,071 مهمة، بنسبة <span dir="ltr">81.88%</span>**، متقدّمًا على Kitesurf
(<span dir="ltr">62.08%</span>) وLightpanda (<span dir="ltr">53.29%</span>) وObscura (<span dir="ltr">44.88%</span>). وبلغت نسبة نجاح Chrome،
المحرّك المرجعي، <span dir="ltr">99.85%</span>.

شُغّل Kitesurf بالإعداد k=1، واحتُسبت المهام غير المشمولة ضمن الإخفاقات.
وتختلف شروط إعادة الاختبار بين الخدمات البعيدة والبرامج المحليّة.
تجد النتائج الكاملة في [تقرير المحرّكات الخمسة](https://github.com/lexmount/Lexbench-Headless-Browser/blob/kitesurf-eval/docs/reports/five-engine-report-20260813.md).

### استهلاك الموارد

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/lexbench-efficiency-map-dark.jpg">
  <img alt="نسبة النجاح ووسيط ذروة استهلاك الذاكرة لكل مهمة في المحرّكات المحلية الأربعة. سجّل Chrome 99.9% و697 MiB، وMoli 80.7% و92 MiB، وLightpanda 43.8% و34 MiB، وObscura 39.5% و39 MiB." src="../assets/lexbench-efficiency-map-light.jpg" width="100%">
</picture>

تقتصر المقارنة على المحرّكات المحلية الأربعة، إذ يتعذّر قياس وقت المعالج
واستهلاك الذاكرة وعدد العمليات في خدمة Kitesurf البعيدة.

في جولة منفصلة شملت 557 مهمة أكملتها المحرّكات الأربعة، بلغ وسيط وقت المعالج
لكل مهمة في Moli <span dir="ltr">**100.6 ms**</span>، ووسيط ذروة استهلاك الذاكرة <span dir="ltr">**92 MiB**</span>،
مقابل <span dir="ltr">**687 ms**</span> و<span dir="ltr">**697 MiB**</span> في Chrome على الترتيب.

أي إنّ Moli استهلك نحو <span dir="ltr">15%</span> من وقت المعالج اللازم لمتصفح Chrome و<span dir="ltr">13%</span> من ذروة استهلاكه للذاكرة.
تجد المنهجية والبيانات الكاملة في [تقرير استهلاك الموارد](https://github.com/lexmount/Lexbench-Headless-Browser/blob/main/docs/reports/resource-card-20260812.md).

#### مثال على جولة عمل لوكيل

| المقياس | Moli | Chromium |
| --- | ---: | ---: |
| الوقت حتى جاهزية CDP | <span dir="ltr">34.85 ms</span> | <span dir="ltr">169.37 ms</span> |
| وسيط زمن النشاط في الجولة (p50) | <span dir="ltr">33.40 ms</span> | <span dir="ltr">57.13 ms</span> |
| ذروة PSS | <span dir="ltr">102.46 MiB</span> | <span dir="ltr">348.82 MiB</span> |
| أقصى عدد للعمليات / خيوط التنفيذ | <span dir="ltr">1 / 24</span> | <span dir="ltr">11 / 123</span> |

### معايير الويب

#### اختبارات WPT

اجتاز Moli **1.612 مليون اختبار** في جولة كاملة واحدة من اختبارات WPT
المختارة حاليًا للتحقّق من وظائف المتصفح التي يحتاج إليها الوكلاء.

## نطاق المشروع

متصفح Moli جاهز للاستخدام في بيئات الإنتاج ضمن مهام الوكلاء المبيّنة في الوثائق.
ويواصل الفريق تطويره ضمن النطاق الآتي.

- يعمل بلا واجهة رسومية أو نافذة دائمة. ولا يستخدم وحدة لتركيب الطبقات على
  معالج الرسوميات (GPU)، ولا يحتفظ ببيانات الرسم لعدّة إطارات.
- لا يهدف إلى مطابقة Chrome بكسلًا ببكسل. ولا يوفّر عرضًا عالي الدقة لمحتوى
  Canvas وWebGL أو تشغيلًا عالي الدقة للوسائط.
- يتيح <span dir="ltr">`--layout`</span> التقاط صور للشاشة بالرسم البرمجي وإنشاء ملفات PDF بخطوط مضمّنة
  مباشرةً عبر CDP أو سطر الأوامر. ولا يشمل ذلك جميع أوضاع الالتقاط والطباعة التي يتيحها Chrome.

يُرجع Moli خطأً صريحًا إذا طلبت عبر البروتوكول عملية لا يدعمها.
ولا يُبلغ عن إجراء أو حدث أو نشاط شبكي لم يقع، ولا عن نتيجة مرئية لم يُنتجها.

## تطوّر عدد النجوم

يحدّث [lexmount/moli-metrics](https://github.com/lexmount/moli-metrics) الرسم البياني كل ساعة وفق سجلّ النجوم.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/lexmount/moli-metrics/main/assets/star-history-dark.svg">
  <img alt="تطوّر عدد نجوم مستودع lexmount/moli بمرور الوقت" src="https://raw.githubusercontent.com/lexmount/moli-metrics/main/assets/star-history.svg" width="100%">
</picture>

## أصدقاء Moli

اكتشف المشاريع والتكاملات وخيارات النشر في [Awesome Moli](https://github.com/lexmount/awesome-moli).

## انضم إلى مجتمع Moli

اطرح سؤالك، أو شاركنا ما تبنيه باستخدام Moli، أو مرّ لإلقاء التحية.

**[انضم إلى Discord](https://discord.gg/4eXGtdWWnq)** · **[رمز QR لمجموعة WeChat](../assets/moli-feedback-wechat-group.png)**

</div>
