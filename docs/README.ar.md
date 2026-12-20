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
      alt="متصفح Moli: البنية أولًا، والبكسلات عند الطلب. متصفح مفتوح المصدر لوكلاء الذكاء الاصطناعي."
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

متصفح Moli متصفح بلا واجهة (headless browser) جاهز للإنتاج، مصمَّم لوكلاء
الذكاء الاصطناعي. يجمع تصميمه، الذي يبني التخطيط (layout) والعرض عند الطلب فقط،
بين بيئة تشغيل متصفح كاملة واستهلاك خفيف للموارد.

يساعد Moli وكيل الذكاء الاصطناعي الخاص بك على جلب صفحات الويب واستخراج محتواها،
والبحث في الويب، وأتمتة مهام المتصفح.

يمكنك استخدامه من سطر الأوامر (CLI)، أو عبر CDP، أو WebDriver Classic، أو WebDriver BiDi.

يعمل Moli على Linux وmacOS وWindows.

## البدء السريع

أعطِ وكيل الذكاء الاصطناعي الخاص بك هذه التعليمات:

<div dir="ltr">

```text
Install the skills under https://github.com/lexmount/moli/tree/main/skills,
follow their instructions to download and install the latest prebuilt Moli
binary, then use moli-webfetch to fetch https://example.com and show me the
result.
```

</div>

### التثبيت المباشر

على Linux أو macOS:

<div dir="ltr">

```sh
curl --proto '=https' --tlsv1.2 -fsSL \
  https://github.com/lexmount/moli/releases/latest/download/moli-installer.sh | sh
```

</div>

على Windows، نفِّذ الأمر التالي في PowerShell:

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
      alt="لعبة HTML5 يعرضها Moli ويجري فحصها عبر Chrome DevTools"
      width="1200"
    />
  </a>
</p>

<p align="center">
  <sub>لعبة HTML5 يعرضها Moli ويجري فحصها مباشرةً عبر Chrome DevTools.</sub>
</p>

<p align="center">
  <a href="../assets/moli-devtools-rust-lang.jpg">
    <img
      src="../assets/moli-devtools-rust-lang.jpg"
      alt="موقع rust-lang.org كما يعرضه Moli ويجري فحصه عبر Chrome DevTools"
      width="1200"
    />
  </a>
</p>

<p align="center">
  <sub>موقع rust-lang.org كما يعرضه Moli، مع إتاحة شجرة DOM وأنماط CSS والأبعاد الهندسية الحية في Chrome DevTools.</sub>
</p>

## الاستخدام من سطر الأوامر

### استخراج صفحة

اعرض الصفحة بصيغة Markdown باستخدام استراتيجية الاكتمال الافتراضية في Moli:

<div dir="ltr">

```bash
moli fetch \
  --dump markdown \
  --wait done \
  https://example.com
```

</div>

أو أعِد مباشرةً شجرة دلالية مضغوطة تناسب النماذج اللغوية:

<div dir="ltr">

```bash
moli fetch \
  --dump semantic_tree_text \
  --wait-selector body \
  https://example.com
```

</div>

للحصول على مخرجات مرئية، فعِّل التخطيط عند الطلب واكتب صورة PNG لمنطقة العرض، أو صورة PNG للمستند كاملًا، أو ملف PDF مقسَّمًا إلى صفحات:

<div dir="ltr">

```bash
moli fetch --layout --dump screenshot https://example.com > page.png
moli fetch --layout --dump screenshot_full https://example.com > full-page.png
moli fetch --layout --dump pdf https://example.com > page.pdf
```

</div>

لتصدير صفحة بعد تفاعل صريح معها، استخدم `--eval` (أو
`--eval-file`) مع `--dump`. يُنفَّذ التعبير بعد جاهزية الصفحة؛
ويُنتظَر اكتمال الوعود (promises)، ويُتابَع أي تنقُّل معلَّق قبل التصدير.
وتُهمَل القيمة التي يعيدها التعبير دون تسلسلها (serialization). وإذا وقع استثناء،
فشل الأمر دون إخراج أي محتوى.

<div dir="ltr">

```bash
moli fetch --eval 'document.querySelector("button.show-details").click()' \
  --dump markdown https://example.com
```

</div>

التعبير المُمرَّر وحده هو الذي ينفِّذ التفاعلات. ومن دون `--dump`،
يحتفظ `--eval` بسلوكه المعتاد في إخراج قيمة التعبير.

نفِّذ `fetch --help` لعرض القائمة الكاملة للخيارات، ومنها صيغ المخرجات،
وانتظار تحميل الصفحة أو الاستجابة، وملفات التعريف (profiles)، وإعدادات الخادم الوسيط (proxy)،
وسياسات الموارد، وخيارات التتبُّع.

### تشغيل خادم الأتمتة

<div dir="ltr">

```bash
# Moli كخادم أتمتة أساسي لأحمال العمل التي تعتمد على DOM أولًا
moli serve

# تفعيل الأبعاد الهندسية الحقيقية، والإدخال بالإحداثيات، ولقطات الشاشة وبث الشاشة
moli serve --layout

# جلب الموارد الاختيارية أيضًا: الصور، والخطوط، والصوت، والفيديو، والوسائط، ومسارات النصوص
moli serve --layout --resource
```

</div>

تخدم نقطة الاتصال نفسها البروتوكولات الثلاثة كلها: CDP، وWebDriver Classic،
وWebDriver BiDi. ويمكن لمكتبة Playwright الاتصال مباشرةً عبر CDP:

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

تتضمن [ساحة تجارب WebMCP](../moli-playground/webmcp/README.md) أداة سطر أوامر لعرض
أدوات WebMCP الأصلية في أي موقع واستدعائها، إلى جانب أمثلة للحجز والمطاعم وطلب البيتزا.

## لماذا Moli

ثلاث خصائص هي الأهم لأحمال عمل الوكلاء، ويجمعها Moli معًا:

- **متكامل الميزات**: JavaScript حقيقي، وDOM، وCSS، والشبكات، والتخزين، والتخطيط،
  ولقطات الشاشة، وبروتوكولات الأتمتة القياسية، وكلها مدمجة في متصفح واحد
  بلا واجهة.
- **سريع**: معظم طلبات الأتمتة لا تحتاج أبدًا إلى عرض مرئي، لذا تتخطى العمليات
  التي تعتمد على البنية أولًا مرحلتي التخطيط والرسم (paint) بالكامل.
- **موفِّر للموارد**: لا يُنشأ التخطيط والبكسلات إلا عند الحاجة، فلا يضطر Moli
  إلى الاحتفاظ باستمرار بحالة مرئية معروضة بالكامل وتحديثها.

ما تحتاجه معظم مهام أتمتة المتصفح فعلًا هو بنية الصفحة، لا عالم مرئي
يُعرَض باستمرار. يعامل Moli شجرة DOM الأصلية وحالة الأنماط على أنهما
المصدر الوحيد للحقيقة، ولا يشغِّل التخطيط أو الرسم البرمجي إلا للعمليات
التي تتطلبهما فعلًا.

| طلب الوكيل | ما يفعله Moli |
| --- | --- |
| استخراج HTML/Markdown، أو الاستعلام في DOM، أو تشغيل JS، أو فحص الشبكة/التخزين | يقرأ حالة بيئة تشغيل المتصفح مباشرةً، دون تشغيل التخطيط أو الرسم |
| قراءة صندوق عنصر، أو اختبار الإصابة (hit-testing) عند إحداثيات، أو إرسال إدخال بالإحداثيات | يُجري حساب تخطيط واحدًا ويحتفظ فقط بآخر شجرة تخطيط مجمَّدة |
| التقاط لقطة شاشة | يعيد البناء من DOM والأنماط الحالية، ويستبدل الشجرة المجمَّدة، ويرسم إطارًا جديدًا، ثم يتخلص من حالة الرسم بعد الاستخدام |
| استطلاع بث الشاشة (screencast) | يقارن البيانات الوصفية للأجيال فقط؛ الحالة غير المتغيرة لا تُخرج أي إطار، أما الحالة المتغيرة فيُعاد بناؤها ويُخرَج إطار جديد واحد |

<p align="center">
  <a href="../assets/moli_ondemand_rendering_flow.svg">
    <img
      src="../assets/moli_ondemand_rendering_flow.svg"
      alt="كيف يعالج Moli الطلب: DOM أولًا افتراضيًا، ولا يُبنى التخطيط والرسم من جديد إلا عند الطلب"
      width="680"
    />
  </a>
</p>

ومع ذلك يتضمن Moli المجموعة الكاملة من القدرات: V8، وCSS، والتخطيط، وتشكيل
النصوص (text shaping)، واختبار الإصابة، والرسم البرمجي، وغيرها. الفرق الوحيد هو *متى*
يجري العمل المرئي، و*كم من الوقت* تُحفَظ نتائجه. ونموذج التكلفة هذا مناسب
خصوصًا للزحف على الويب (crawling)، ووكلاء استخدام المتصفح، وخطوط الاسترجاع،
وبيئات التقييم، وأحمال عمل التعلم المعزَّز.

## القدرات الحالية

- **بيئة تشغيل ويب كاملة**: تحليل HTML متدفق، وDOM أصلي، وJavaScript عبر V8،
  والوحدات والمؤقتات والمهام الدقيقة (microtasks) والأحداث، والإطارات المضمَّنة (iframes) والعمّال (workers)، وتتالي CSS،
  وFetch/XHR/WebSocket، وملفات تعريف الارتباط (cookies)، وWebCrypto، وتخزين مقيَّد بملف التعريف
  (localStorage وIndexedDB وOPFS).
- **مخرجات محسَّنة للاستخراج**: تُنتج أداة سطر الأوامر مباشرةً HTML وMarkdown
  وJSON وأشجارًا نصية دلالية. وعند تحويل الصفحة إلى تمثيل نصي (serialization)،
  يمكنها تضمين محتوى الإطارات المضمَّنة (iframes). كما تتيح انتظار
  المحدِّدات أو السكربتات أو الاستجابات وتتبُّع الشبكة.
- **ملف تنفيذي موحَّد للأتمتة**: تتشارك CDP وWebDriver Classic وWebDriver BiDi
  النواة والمجدوِل نفسيهما. ولا حاجة إلى ChromeDriver أو geckodriver منفصل،
  ولا إلى تثبيت متصفح.
- **قدرات مرئية حقيقية عند الطلب**: أضِف `--layout` لتفعيل بناء الصناديق
  الكامل، وتخطيط Taffy، وتخطيط النصوص عبر Parley، واختبار الإصابة والإدخال المعتمدين على التخطيط،
  ولقطات منطقة العرض، وإطارات بث الشاشة في DevTools التي ترسمها وحدة المعالجة المركزية بتردد منخفض.
- **خيارات تشغيل قابلة للتحكم**: ملفات التعريف (profiles)، وملفات تعريف الارتباط (cookies)، وذاكرة HTTP المؤقتة، والخوادم الوسيطة،
  وعائلات الموارد، وحدود الاتصالات، والمهل الزمنية، وسياسة حظر الاتصال المباشر بعناوين IP الخاصة،
  وتجاوز وكيل المستخدم (user agent)، والسجلات التشخيصية، وتشخيص الشبكة، كلها
  متاحة.

## علاقة Moli بـ Lexmount

متصفح Moli هو متصفح Lexmount المفتوح المصدر الذي يعمل بلا واجهة رسومية.
وتجمع خدمة Lexmount Browser المبنيّة عليه بين بيئة التشغيل السحابية المُدارة
ومستوى التحكّم (control plane).

**يمكن استخدام المتصفح مفتوح المصدر بلا واجهة استخدامًا كاملًا دون Lexmount Browser.**

## التحكم في التكلفة

عمليات المتصفح المكلفة في Moli تتطلب تفعيلًا صريحًا، ولا تكون مفعَّلة
افتراضيًا أبدًا:

| الوضع أو الخيار | السلوك |
| --- | --- |
| الافتراضي | `LayoutPolicy::Mock`: أبعاد هندسية حتمية بصيغة متوافقة، دون تخطيط أو رسم حقيقي |
| `--layout` | `LayoutPolicy::Lazy`: تخطيط حقيقي، وأبعاد هندسية، واختبار إصابة، وإدخال بالإحداثيات، ولقطات شاشة، وبث شاشة |
| `--realtime` | `LayoutPolicy::Realtime`: يُبقي الأبعاد الهندسية المرئية على الشاشة محدَّثة ويعيد استخدام عمل التخطيط الصالح |
| `--resource` | جلب كل عائلات الموارد المرئية والوسائطية الاختيارية |
| `--image`، `--font`، `--audio`، `--video`، `--media`، `--text-track` | تفعيل عائلة واحدة محددة من الموارد الاختيارية |
| `--profile-dir`، `--http-cache-dir`، `--cookie` | تفعيل ما يحتاجه حمل العمل فقط من التخزين الدائم |

مع التخطيط عند الطلب، يبني أول طلب للأبعاد الهندسية التخطيطَ الحالي وينشره.
وتستخدم قراءات الأبعاد العادية آخر نسخة منشورة إلى أن يحدث تحديث صريح، مثل
لقطة شاشة. أما التخطيط الفوري (Realtime) فيحدِّث الأبعاد المرئية كلما تغيَّر المستند،
ويعيد استخدام عمل التخطيط الصالح بين التحديثات.
ويستخدم الاشتراك في بث الشاشة رمزًا لحالة العرض المرئية لتخطي الإطارات التي
لم تتغير مدخلاتها.

## البنية المعمارية

متصفح Moli نواة متصفح مستقلة، وليس غلافًا حول Chromium. هو مبني بلغة
Rust، وله قواعده الخاصة للملكية ودورة الحياة، ويعتمد على:

- `libcurl`: نقل الشبكة وبيئة تشغيل الطلبات المتعددة
- `html5ever`: تحليل HTML
- `rusty_v8` / V8: تنفيذ JavaScript
- Servo/Stylo: المحدِّدات، والتتالي، والأنماط المحسوبة
- Taffy + Parley: تخطيط الصناديق والنصوص
- AnyRender/Vello CPU ومنظومة الصور في Rust: العرض البرمجي

تغذي شجرة DOM الأصلية وStylo كل جولة تخطيط. تُحرِّر جولات التخطيط عند الطلب
شجرة العمل الخاصة بها، بينما يحتفظ وضع Realtime بشجرة عمل يملكها المستند وبذاكرات مؤقتة
رقمية للتخطيط التزايدي. كل نسخة منشورة للشاشة تملك
`FrozenLayoutTree` مستقلة عن DOM، تضم الأبعاد الهندسية للصناديق والأجزاء، وتخطيطات SVG
المحسوبة، وتخطيطات CSS التي تضمِّنها عناصر SVG من نوع `foreignObject`. وتستعلم الأبعاد الهندسية
والتمرير واختبار الإصابة والمراقِبات (observers) من تلك النسخة المنشورة. أما عمليات الالتقاط فتبني
`PaintSnapshot` يضم الموارد اللازمة لعرض مخرجاتها. ويمكن لوضع Realtime
أيضًا الاحتفاظ بمدخلات الرسم لإعادة تشغيل النسخة المنشورة الحالية.

## قياس الأداء

تُظهر القياسات التالية حدود قدرات Moli الحالية. وهي تغطي
مواقع ويب حقيقية، وعملاء أتمتة، وفحوصًا لسلوك Chromium/WPT، ومجموعة كبيرة من
اختبارات الانحدار عبر nextest.

| المحور | الاختبارات | Moli |
| --- | --- | --- |
| [الزحف على الويب وجلب الصفحات](#الزحف-على-الويب-وجلب-الصفحات) | زحف مختلط على الويب العام، 192 عنوان URL؛ وWeb Fetch، 430 مهمة على مواقع حية و545 صفحة محفوظة | 103 صفحات مفيدة (53.6%)؛ ونسبة نجاح 89.8% ودرجة استخراج 39.27%، في المركز الأول بين خمسة متصفحات |
| [أتمتة المتصفح](#أتمتة-المتصفح) | Lexbench-Headless-Browser، 1,308 مهمة قابلة للمقارنة | نجاح 81.9%؛ وChrome 99.8% |
| [استهلاك الموارد](#استهلاك-الموارد) | 557 مهمة أكملتها المحركات المحلية الأربعة كلها؛ وجولة واحدة نموذجية لوكيل | 15% من وقت المعالج لدى Chrome و13% من ذروة ذاكرته |
| [معايير الويب](#معايير-الويب) | اختبارات WPT مختارة | نجاح 1.612 مليون اختبار |

### الزحف على الويب وجلب الصفحات

#### اختبار الزحف المختلط على الويب العام

يغطي الاختبار 192 عنوان URL عامًا من مواقع صينية ودولية كبرى. ولا تُحسب
الصفحة ناجحة إلا إذا أنتجت محتوى ذا معنى بعد تشغيل
JavaScript؛ فلا تُحسب استجابة HTTP 200، ولا صفحة التحدي، ولا جدار تسجيل الدخول، ولا الاستجابة الفارغة، ولا
التطبيق الذي لا يعرض سوى هيكله الفارغ.

| المتصفح | الصفحات المفيدة | نسبة النجاح | الزمن الوسيط | وسيط RSS |
| --- | ---: | ---: | ---: | ---: |
| **Moli** | **103** | **53.6%** | **1.43 s** | **73 MiB** |
| Chrome Headless | 101 | 52.6% | 1.43 s | 773 MiB |
| Lightpanda | 85 | 44.3% | 0.97 s | 40 MiB |
| Obscura | 57 | 29.7% | 1.30 s | 39 MiB |

#### Web Fetch

نقارن Moli بأربعة متصفحات أخرى على مواقع حية وعلى صفحات محفوظة.
انقر على عنوان للتبديل؛ يعرض كل صف نتيجة Moli (بالأخضر) مقابل نطاق نتائج
المتصفحات الأربعة الأخرى. [التقرير الكامل](https://browser.lexmount.com/blog/webfetch-benchmark)
· ولإعادة القياس استخدم [Webstone](https://github.com/lexmount/webstone)
([الدليل](https://github.com/lexmount/webstone/blob/main/src/harness/web_fetch/README.md)).

<details name="web-fetch-chart" open>
<summary><strong>مواقع حية · LexBench-Web-Fetch، 430 مهمة</strong></summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/webfetch-live-dark.svg">
  <img alt="نسبة النجاح في 430 مهمة على مواقع حية. الإجمالي: Moli 386/430 (89.8%)، Chromium 234، Lightpanda 228، Obscura 223، Kitesurf 192. مكافحة الروبوتات: Moli 88/100، وأفضل منافس 37. المواقع الشائعة: Moli 91، وأفضل منافس 58. المواقع الديناميكية: Moli 90، وأفضل منافس 58. المواقع الثابتة: Moli 97، وChromium 99. المستندات والوسائط: Moli 20/30، وأفضل منافس 17." src="../assets/webfetch-live-light.svg" width="100%">
</picture>

يتطلب النجاح في المهمة الوصول إلى الموقع واستخراج المحتوى الصحيح معًا
([مجموعة البيانات، إصدار v1.0.0](https://huggingface.co/datasets/Lexmount/LexBench-Web-Fetch/tree/v1.0.0)).

<details>
<summary>الأرقام الدقيقة</summary>

| الطريقة | الإجمالي | الثابتة /100 | مكافحة الروبوتات /100 | الشائعة /100 | الديناميكية /100 | المستندات والوسائط /30 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Moli | **386/430 · 89.8%** | 97 | **88** | **91** | **90** | **20** |
| Chromium | 234/430 · 54.4% | **99** | 5 | 58 | 58 | 14 |
| Lightpanda | 228/430 · 53.0% | 92 | 37 | 38 | 44 | 17 |
| Obscura | 223/430 · 51.9% | 94 | 16 | 53 | 43 | 17 |
| Kitesurf | 192/430 · 44.7% | 90 | 10 | 40 | 41 | 11 |

تعرض الخلايا عدد المهام الناجحة. ويجمع العمود الأخير محتوى المستندات، والوسائط
المباشرة، والوسائط المضمَّنة في صفحات الويب.

</details>

</details>

<details name="web-fetch-chart">
<summary><strong>صفحات محفوظة · WebMainBench، 545 صفحة</strong></summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/webmainbench-dark.svg">
  <img alt="جودة الاستخراج على 545 صفحة محفوظة. الإجمالي: Moli 39.27%، Lightpanda 35.00%، Kitesurf 33.43%، Obscura 31.03%، Chromium 27.02%. الشيفرة: Moli 91.06%، وأفضل منافس 84.71%. يتأخر Moli عن أفضل طريقة منافسة في النص والصيغ الرياضية ومحتوى الجداول وبنيتها." src="../assets/webmainbench-light.svg" width="100%">
</picture>

استخراج المحتوى الرئيسي مقيَّمًا مقابل تعليقات توضيحية بشرية، دون وصول مباشر إلى المواقع
([مجموعة البيانات](https://github.com/lexmount/WebMainBench/tree/lex-main)).

<details>
<summary>الأرقام الدقيقة</summary>

| الطريقة | صفحات بمحتوى مُستخرَج | الإجمالي | النص | الشيفرة | الصيغ الرياضية | محتوى الجداول | بنية الجداول |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Moli | 545/545 | **39.27%** | 40.73% | **91.06%** | 28.20% | 22.62% | 13.75% |
| Lightpanda | 545/545 | 35.00% | 41.52% | 84.71% | 12.97% | 21.81% | **14.00%** |
| Obscura | 543/545 | 31.03% | **41.88%** | 81.82% | **31.39%** | 0.03% | 0.00% |
| Chromium | 545/545 | 27.02% | 39.40% | 35.86% | 21.12% | **25.01%** | 13.73% |
| Kitesurf | 524/545 | 33.43% | 36.99% | 80.70% | 19.32% | 18.25% | 11.87% |

يبيّن العمود الثاني عدد الصفحات التي أُنتج لها محتوى Markdown غير فارغ ضمن المهلة،
بعد استبعاد صفحات الخطأ. ويقيس عمود «النص» جودة استخراج النص.

</details>

</details>

### أتمتة المتصفح

#### أداء Moli في Lexbench-Headless-Browser

تضم المجموعة الكاملة لـ [Lexbench-Headless-Browser](https://github.com/lexmount/Lexbench-Headless-Browser)
1,928 مهمة تغطي CDP الخام، و13 أداة أتمتة بإصدارات مثبَّتة
منها Playwright وPuppeteer وSelenium، ودلالات منصة الويب. ولإدراج
Kitesurf، المتاح فقط بوصفه نقطة اتصال بعيدة، يستخدم الرسم البياني أدناه
1,308 مهمة قابلة للمقارنة. وتطبِّق كل المتصفحات قواعد اختيار المهام نفسها.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/lexbench-five-engine-caliber-b-dark.jpg">
  <img alt="نسبة نجاح المهام لخمسة متصفحات بلا واجهة على 1,308 مهمة قابلة للمقارنة: Chrome 99.8%، Moli 81.9%، Kitesurf 62.1%، Lightpanda 53.3%، Obscura 44.9%" src="../assets/lexbench-five-engine-caliber-b-light.jpg" width="100%">
</picture>

**اجتاز Moli 0.1.1 عدد 1,071 مهمة، بنسبة نجاح 81.88%**، متقدمًا على Kitesurf
بنسبة 62.08%، وLightpanda بنسبة 53.29%، وObscura بنسبة 44.88%؛ أما Chrome، المحرك
المرجعي، فبلغ 99.85%. شُغِّل Kitesurf بقيمة k=1، وتُحسب المهام غير المغطاة غير ناجحة،
وتختلف ظروف إعادة إنتاج النتائج لخدمة بعيدة عن ظروف الملفات
التنفيذية المحلية. راجع
[تقرير المحركات الخمسة](https://github.com/lexmount/Lexbench-Headless-Browser/blob/kitesurf-eval/docs/reports/five-engine-report-20260813.md)
في مستودع القياس للاطلاع على النتائج الكاملة.

### استهلاك الموارد

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/lexbench-efficiency-map-dark.jpg">
  <img alt="نسبة نجاح المهام مقابل الوسيط لذروة الذاكرة لكل مهمة للمحركات المحلية الأربعة: Chrome عند 99.9% و697 MiB، وMoli عند 80.7% و92 MiB، وLightpanda عند 43.8% و34 MiB، وObscura عند 39.5% و39 MiB" src="../assets/lexbench-efficiency-map-light.jpg" width="100%">
</picture>

لأن Kitesurf خدمة بعيدة، لا يمكن قياس استهلاكه للمعالج والذاكرة وعدد العمليات.
لذلك تقتصر مقارنة الموارد على المحركات المحلية
الأربعة. وتقتصر جولة منفصلة من 557 مهمة على المهام التي أكملتها المحركات الأربعة كلها.
كان الوسيط لوقت المعالج لكل مهمة في Moli **100.6 ms**، والوسيط لذروة الذاكرة
**92 MiB**؛ بينما سجَّل Chrome **687 ms** و**697 MiB** على الترتيب. أي إن Moli استهلك
نحو 15% من وقت المعالج لدى Chrome و13% من ذروة ذاكرته. راجع
[بطاقة الموارد](https://github.com/lexmount/Lexbench-Headless-Browser/blob/main/docs/reports/resource-card-20260812.md)
في مستودع القياس للاطلاع على المنهجية والبيانات الكاملة.

#### حمل عمل نموذجي لوكيل

| المقياس | Moli | Chromium |
| --- | ---: | ---: |
| جاهزية CDP | 34.85 ms | 169.37 ms |
| زمن نشاط الجولة (p50) | 33.40 ms | 57.13 ms |
| ذروة PSS | 102.46 MiB | 348.82 MiB |
| ذروة العمليات / الخيوط | 1 / 24 | 11 / 123 |

### معايير الويب

#### اختبارات WPT

في مجموعة WPT المختارة حاليًا للتحقق من نطاق Moli بوصفه متصفحًا للوكلاء، نجح
في تشغيل كامل واحد **1.612 مليون اختبار**.

## نطاق المشروع

ضمن سيناريوهات متصفح الوكلاء المحددة في توثيقه، متصفح Moli جاهز
للاستخدام في بيئات الإنتاج، ولا يزال قيد التطوير النشط.

وتشمل حدوده المقصودة حاليًا:

- لا واجهة رسومية للمتصفح، ولا نافذة دائمة، ولا مركِّب رسوميات عبر GPU، ولا بنية رسم
  تحتفظ بإطارات متعددة.
- لا يسعى إلى التطابق مع Chrome بكسلًا ببكسل، ولا يوفر تشغيلًا عالي الدقة
  لـ Canvas أو WebGL أو الوسائط.
- يدعم `--layout` لقطات الشاشة البرمجية وإنشاء ملفات PDF أصلية بخطوط مضمَّنة عبر CDP/CLI،
  لكن لم تُنفَّذ كل أوضاع لقطات الشاشة أو الطباعة الموجودة في Chrome.

مسارات البروتوكول غير المدعومة تعيد أخطاء صريحة؛ فلا يتظاهر Moli أبدًا بأن
إجراءً في المتصفح، أو حدثًا، أو ملاحظةً للشبكة، أو نتيجةً مرئية قد حدثت.

## تاريخ النجوم

يُولَّد كل ساعة من السجل الزمني للنجوم بواسطة [lexmount/moli-metrics](https://github.com/lexmount/moli-metrics).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/lexmount/moli-metrics/main/assets/star-history-dark.svg">
  <img alt="تاريخ النجوم لمستودع lexmount/moli" src="https://raw.githubusercontent.com/lexmount/moli-metrics/main/assets/star-history.svg" width="100%">
</picture>

## أصدقاء Moli

اعثر على المشاريع والتكاملات وخيارات النشر في
[Awesome Moli](https://github.com/lexmount/awesome-moli).

## انضم إلى مجتمع Moli

اطرح أسئلتك، وشارك ما تبنيه باستخدام Moli، أو ألقِ التحية فقط.

**[Discord](https://discord.gg/4eXGtdWWnq)** · **[رمز QR لمجموعة WeChat](../assets/moli-feedback-wechat-group.png)**

</div>
