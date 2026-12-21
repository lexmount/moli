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
| [الزحف على الويب وجلب الصفحات](#الزحف-على-الويب-وجلب-الصفحات) | زحف إلى 192 عنوان URL، واختبار Web Fetch على 532 مهمة في مواقع فعلية و545 صفحة محفوظة | 103 صفحات مفيدة (53.6%)، ونسبة نجاح 75.6% على المواقع الفعلية، ودرجة استخراج 55.53 للصفحات المحفوظة |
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

اختر عنوانًا للتبديل بين الرسمين. تمثل النقطة الخضراء نتيجة Moli 1.1.31 ويمثل الشريط الرمادي نطاق نتائج المتصفحات الأربعة الأخرى.

<details name="web-fetch-chart" open>
<summary><strong>مواقع فعلية · LexBench-Web-Fetch، 532 مهمة</strong></summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/webfetch-live-dark.svg">
  <img alt="المهام الناجحة (532) · Moli 402/532 (75.6%), Chromium 312, Lightpanda 308, Obscura 301, Kitesurf 231" src="../assets/webfetch-live-light.svg" width="100%">
</picture>

يتطلب النجاح الوصول إلى الصفحة وإرجاع المحتوى الصحيح.

[ترتيب Webstone](https://webstone.lexmount.io/?benchmark=lexbench-webfetch&version=v5.0.0) · [خطوات إعادة الاختبار](https://github.com/lexmount/webstone/blob/main/src/harness/web_fetch/HEADLESS.md) · [مجموعة البيانات](https://huggingface.co/datasets/Lexmount/LexBench-Web-Fetch/tree/v5.0.0)

<details>
<summary>النتائج التفصيلية</summary>

| المتصفح | الإجمالي | ثابتة /102 | ديناميكية /100 | شائعة /100 | وصول مقيّد /100 | مقالات /100 | مستندات ووسائط /30 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Moli | **402/532 · 75.6%** | **91** | **80** | 53 | **72** | **90** | **16** |
| Chromium | 312/532 · 58.6% | 89 | 71 | **57** | 15 | 69 | 11 |
| Lightpanda | 308/532 · 57.9% | 83 | 57 | 55 | 24 | 77 | 12 |
| Obscura | 301/532 · 56.6% | 87 | 44 | 56 | 16 | 84 | 14 |
| Kitesurf | 231/532 · 43.4% | 71 | 30 | 22 | 18 | 77 | 13 |

يجمع العمود الأخير 10 مستندات و17 عنصر وسائط مضمّنًا و3 ملفات وسائط بروابط مباشرة. أُجريت الاختبارات في أوقات مختلفة واستُخدم إصدار مختلف من أداة التقييم مع Obscura.

</details>

</details>

<details name="web-fetch-chart">
<summary><strong>صفحات محفوظة · WebMainBench، 545 صفحة</strong></summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/webmainbench-dark.svg">
  <img alt="درجة الاستخراج (545) · Moli 55.53, Chromium 49.86, Lightpanda 47.27, Kitesurf 46.19, Obscura 39.04" src="../assets/webmainbench-light.svg" width="100%">
</picture>

يقارن WebMainBench نص Markdown المستخرج من صفحات HTML المحفوظة بتعليقات توضيحية أعدّها بشر.

[ترتيب Webstone](https://webstone.lexmount.io/?benchmark=webmainbench&version=v3.3.0) · [خطوات إعادة الاختبار](https://github.com/lexmount/webstone/blob/main/src/harness/web_fetch/WEBMAINBENCH.md) · [مجموعة البيانات](https://huggingface.co/datasets/Lexmount/LexBench-WebMainBench/tree/7b1c20438cf9c2fb9d17dc81fbaa86fb9c4fec25)

<details>
<summary>النتائج التفصيلية</summary>

| المتصفح | الإجمالي | الشيفرة | النص | الصيغ الرياضية | محتوى الجداول | بنية الجداول |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Moli | **55.53** | **91.76** | 41.66 | 63.41 | 49.37 | **31.43** |
| Chromium | 49.86 | 78.66 | 38.77 | 46.32 | **55.26** | 30.32 |
| Lightpanda | 47.27 | 87.73 | 41.54 | 28.87 | 47.43 | 30.78 |
| Kitesurf | 46.19 | 76.26 | 37.09 | 46.56 | 46.39 | 24.62 |
| Obscura | 39.04 | 81.82 | **41.89** | **71.40** | 0.07 | 0.01 |

النتيجة الإجمالية هي متوسط الدرجات الخمس. شمل التقييم 545 صفحة للنص و110 للشيفرة و113 للصيغ الرياضية و81 لكل من مقياسَي الجداول.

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
