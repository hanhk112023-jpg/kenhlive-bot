# vnbypass

Ba giao diện, cùng một API đã reverse từ HAR:

- **Bot Telegram** (`rust/`) — bot chính thức, viết 100% bằng Rust trừ phần trình duyệt. Nó giữ hàng đợi, lệnh, trạng thái trực tiếp và hộp thư của Mini App.
- **Telegram Mini App** (`webapp/index.html`) — nhập link trong webview, bot xử lý, kết quả hiện lại trong app (poll `webapp/results.json`). URL của app lấy từ `webapp/URL` hoặc biến `WEBAPP_URL`.
- **userscript** (`userscript/vnbypass.user.js`) — chạy trong trình duyệt của bạn trên vnbypass.com. Captcha bạn tự bấm, script ký và gọi API, tự chạy tiếp khi kết quả vẫn là link rút gọn.

Phần duy nhất còn Python là **browser worker** (`tools/camoufox_worker.py` + `vnbypass/client.py`, `vnbypass/js.py`): camoufox là thư viện Python và là backend duy nhất đã đo được là lấy được token Turnstile trên runner. Rust điều khiển nó qua pipe JSON-lines. Toàn bộ phía bot — lệnh, hàng đợi, trạng thái, hộp thư — nằm trong `rust/`.

## 0. Userscript — cài và dùng

Cần: Firefox + [Violentmonkey](https://addons.mozilla.org/firefox/addon/violentmonkey/) hoặc [Tampermonkey](https://addons.mozilla.org/firefox/addon/tampermonkey/); Chrome/Edge + Tampermonkey. Không cần Node, không cần build.

1. Mở link cài:
   `https://raw.githubusercontent.com/hanhk112023-jpg/kenhlive-bot/main/userscript/vnbypass.user.js`
   Trình quản lý userscript bật trang cài, bấm **Install**.
2. Mở `https://vnbypass.com/` và tải lại trang (Ctrl+R). Nút đỏ **Vượt** xuất hiện ở góc dưới phải, và mục **Vượt** nằm trong thanh menu trên cùng.
3. Bấm **Vượt** để mở bảng, dán link bị khoá (dạng đầy đủ hoặc `link4m.org/go/...`), bấm **Vượt**.
4. Bấm vào ô **Cloudflare Turnstile** trên trang (script chờ đúng token đó). Bảng hiện `Chờ bạn bấm ô Cloudflare… Ns`.
5. Khi server trả captcha, ảnh hiện ngay trong bảng. Nhập đáp án, bấm **Xác nhận**. Các loại được hỗ trợ: `text_image` (nhập chữ), lưới `grid3x3` / `relational` / `oddoneout` / `iconrush` / `spatial` (bấm ô), `order` (bấm theo thứ tự), `countshapes` / `pointclick` (bấm lên ảnh), `audio`, và reCAPTCHA iframe. Loại khác thì bấm **Bỏ qua** để server phát cái mới.
6. Kết quả hiện trong bảng kèm đường đi `link4m.org → linkvertise.com → mediafire.com` và nút **Copy**. Nếu kết quả vẫn là link rút gọn đã biết, script tự chạy bước tiếp — chỉ cần bấm lại ô Cloudflare khi nó yêu cầu.

Lịch sử 12 link gần nhất nằm trong bảng; bấm vào một dòng để nạp lại link đó. **Ctrl+Enter** trong ô nhập để chạy.

Userscript không gửi gì ra ngoài: mọi request đều tới `/api/web/*` cùng origin, token Turnstile đọc từ widget của chính trang.

## Bot Telegram

Bot chạy trên GitHub Actions (`bot-v2.yml`), gọi API bằng camoufox, tự kiểm tra host và chạy tiếp chuỗi, hiện trạng thái từng bước trong chat. Phần Telegram/hàng đợi/hộp thư là Rust; chỉ tiến trình trình duyệt là Python. Workflow `vnbypass-bot (v2)` là workflow đang chạy.

Bốn chặn ngõ đã gỡ để bot chạy được lần nào hay lần ấy nằm ở mục 2.

**Trạng thái thật của bot:** chạy ổn định trên runner GitHub, không cần proxy. Đo liên tiếp 6 run Diagnose thì cả 6 ra token và cả 6 bypass thành công, trả đúng link mediafire trong HAR. Bot Telegram cũng đã xác nhận bằng một lệnh thật: `✅ Xong · 0.00s · engine link4m` kèm đích mediafire.

Hai nguyên nhân làm Turnstile hỏng trước đó đều là lỗi trong repo, không phải uy tín IP:

1. `page.route("**/*")` — dù chỉ chặn host quảng cáo bằng pattern, bản thân việc đăng ký route đưa mọi request của page qua lớp interception của Playwright và challenge không hoàn tất. Đo 9 run, 3 mỗi biến thể: có route → 0/3 token, không route → 3/3 token. Host quảng cáo giờ bị chặn trong `/etc/hosts` (`0.0.0.0`), không đụng tới network stack của trình duyệt.
2. Hai path dùng hai cấu hình: `diagnose` truyền UA Windows / prefs legacy / render own, còn `bypass` dùng mặc định của dataclass. Giờ cả hai và bot dùng chung một cấu hình đã đo.

Ngoài ra: hop đầu không nạp lại trang (`start()` đã nạp); nạp lại làm api.js tải hai lần và Cloudflare trả `600010`. Sau khi render, host được đánh dấu `data-rendered='1'` để widget của ta không bị render đè.

## 1. API vnbypass — bản đồ đầy đủ

Ba endpoint. Không có endpoint nào cần `cf_clearance`, không cần cookie phiên, không cần đăng nhập.

| Method | Path | Trả về |
|---|---|---|
| GET | `/api/web/challenge` | `{nonce, ts, token, siteKey}` |
| POST | `/api/web/bypass` | `202 {status:"pending", jobId, token, poll}` hoặc `{status:"success", result, engine, time, isUrl}` |
| GET | `/api/web/bypass/job/{jobId}?token={jobToken}` | trạng thái job: `pending` / `success` / `error` / `captcha` |
| POST | `/api/web/bypass/job/{jobId}/answer?token={jobToken}` | nộp đáp án captcha `{answer}` hoặc bỏ qua `{skip:true}` |

### Ký request

`/api/web/bypass` chỉ nhận request có chữ ký. Thuật toán, đối chiếu byte-for-byte với request trong file HAR:

```
envelope   = base64url(JSON.stringify({url, turnstileToken, captchaV3Token}))
X-Web-Nonce = challenge.nonce
X-Web-Ts    = challenge.ts            (ms)
X-Web-Token = challenge.token
X-Web-Sig   = hex(HMAC-SHA256(key = challenge.token, msg = envelope))
body        = {"e": envelope}
```

`challenge.token` cấp mới mỗi lần và **dùng một lần**. Gửi lại đúng request cũ lần hai trả về `403 Invalid or expired request session`. Chữ ký sai cũng ra đúng lỗi đó. Vì khoá ký chính là token do server phát, không có secret nào nằm trong JS của trang.

Xác nhận: HMAC tính lại từ `token` + `envelope` của request đã bắt trong HAR ra đúng `x-web-sig: cba08b05…86bb`. Code trong `vnbypass/js.py` chạy lại thuật toán này và cho ra đúng chữ ký đó (xem mục 7).

### Cổng chặn, theo đúng thứ tự server kiểm tra

0. **Không có gì.** API không đòi cookie, không đòi `cf_clearance`, không đòi đăng nhập. Cái duy nhất chặn được là Turnstile ở bước 4.
1. **User-Agent.** `python-requests/2.31.0` hoặc UA rỗng → `403 {"message":"Forbidden"}`. UA trình duyệt bất kỳ → qua.
2. **URL.** Không bắt đầu bằng `http://` / `https://` → `400 Please enter a full URL starting with http:// or https://`. Kiểm tra này xảy ra **trước** Turnstile, nên bot chặn tại máy.
3. **Phiên ký.** Thiếu header hoặc chữ ký sai → `403 Invalid or expired request session`.
4. **Cloudflare Turnstile.** Token sai/rỗng → `403 Browser verification failed`.
5. **Giới hạn tần suất.** Khoảng 10 lần POST / 60 giây / IP → `429 Too many requests. Please wait 1 minute and try again!`.

### Turnstile

- Sitekey: `0x4AAAAAAGCCn75n3dIofX1U`, render explicit vào `#turnstileWidget` trên trang chủ.
- Server xác thực bằng siteverify; token gắn với phiên TLS sinh ra nó. Không thể chế tạo, không thể replay, không lấy được từ HAR (token trong HAR đã chết).
- Trang còn gửi kèm reCAPTCHA v3 (`render=6Lf_njguAAAAAC4kR6s2oeD9wDppW8OWb1bAK8EY`, action `bypass`) trong trường `captchaV3Token`. Trang tự gửi chuỗi rỗng khi không lấy được token, nên bot cũng vậy và để server quyết.

## 2. Bốn thứ chặn đường, theo đúng thứ tự gặp phải

Ghi lại vì mỗi cái đều im lặng và chỉ lộ ra khi soi log:

1. **uBlock Origin của camoufox.** Camoufox bật sẵn uBO; filter list của nó chặn `challenges.cloudflare.com` nên `api.js` không chạy, `window.turnstile` không tồn tại, widget trống. Sửa: `exclude_addons=[DefaultAddons.UBO]`.
2. **Firefox ETP + partition storage.** Log console: `Blocked https://challenges.cloudflare.com^userContextId=6 third party from extracting canvas data` và `WebGL context was lost`. Challenge cần đọc canvas và cần storage không bị chia vùng. Sửa: `TURNSTILE_PREFS` trong `vnbypass/client.py` (tắt tracking protection, tắt network state partitioning, `cookieBehavior=0`, bật lại WebGL).
3. **DNS: `brunhild.challenges.cloudflare.com` chỉ có bản ghi AAAA.** Runner GitHub không có IPv6 → `ERR_NAME_NOT_RESOLVED` → widget xoá iframe và retry mỗi 18 giây, không bao giờ ra token. Đây là lý do cả ba backend đều thất bại giống nhau. Sửa: `vnbypass/hosts.py` lấy IPv4 nhúng trong AAAA (`2606:4700::6812:1192` → `104.18.17.146`) và ghi alias vào `/etc/hosts`; workflow chạy bước này bằng `sudo`.
4. **Firefox Xray.** Token về rồi nhưng bước ký chết: `Accessing TypedArray data over Xrays is slow, and forbidden`. `page.evaluate` chạy trong sandbox có Xray wrapper, `b64url` duyệt `Uint8Array` và `crypto.subtle.importKey` nhận `Uint8Array` đều bị chặn ở đó. Sửa: `Client._eval_main` chèn code qua thẻ `<script>` (luôn chạy ở main world) và nhận kết quả qua data attribute.

Chọn backend bằng số đo trên runner, không bằng cảm giác: camoufox ra token 666 ký tự, chromium bị Turnstile từ chối với mã `600010`, firefox không hoàn tất challenge.

## 3. "Vượt Cloudflare" thực chất là gì

Cloudflare ở đây **không** phải một thử thách WAF trên đường API. Kiểm chứng:

- `curl` với UA trình duyệt gọi thẳng `/api/web/challenge` → `200`, không có `cf_clearance`, không có cookie nào.
- Không có `cf-mitigated`, không có trang "Just a moment".
- Toàn bộ cookie trong HAR (`pp_*`, `sb_*`, `dom3…`, `vrk…`) là của mạng quảng cáo ProfitOn, không phải Cloudflare, và API không cần chúng.

Cái chặn là **Turnstile do chính ứng dụng gắn**. Nên "vượt Cloudflare" = lấy được một token Turnstile hợp lệ. Cách làm trong repo này: camoufox mở đúng trang, render đúng widget, chờ token, rồi gọi API bằng `fetch()` **từ trong trang** — cookie, origin, referer, TLS session đều là của trình duyệt thật. Không replay header, không giả UA, không dựng lại cookie jar.

Camoufox (Firefox đã vá fingerprint) được chọn vì Turnstile chấm điểm theo fingerprint + IP. Chromium headless mặc định gần như luôn bị đẩy sang challenge tương tác.

IP datacenter của GitHub Actions không còn là vấn đề sau khi bỏ `page.route`. Nếu log báo `turnstile produced no token`, xem lại mục 9 trước khi nghĩ đến proxy: phần lớn lỗi trước đây do cấu hình trong repo, không do IP. `PROXY_URL` vẫn được hỗ trợ nhưng không bắt buộc.

## 4. Kiến trúc

```
rust/src/main.rs      vòng long-poll Telegram, hàng đợi, lệnh, trạng thái, một job/lần
rust/src/tg.rs        Bot API client
rust/src/mailbox.rs   hộp thư Mini App ↔ bot (webapp/inbox.json, results.json)
rust/src/support.rs   so khớp host với danh sách hỗ trợ (data/supported.json)
rust/src/worker.rs    cầu JSON-lines tới tiến trình camoufox
tools/camoufox_worker.py  tiến trình trình duyệt duy nhất còn lại bằng Python
vnbypass/client.py     camoufox + vòng đời job (submit → poll → captcha → answer)
vnbypass/js.py         JS chạy trong trang: ký HMAC, fetch API, mirror token
vnbypass/support.py    kiểm tra link có trong danh sách hỗ trợ
vnbypass/supported.py  90 domain / 32 nền tảng, sinh từ /supported
vnbypass/tg.py         Bot API client, chỉ stdlib
tools/refresh_supported.py   sinh lại supported.py
tools/probe.py         chạy thử một link từ terminal, không cần Telegram
```

Một trình duyệt, một trang, một job tại một thời điểm. Turnstile token dùng một lần nên mỗi job nạp lại trang. Vòng nhận update không bao giờ bị chặn bởi job đang chạy: nó chỉ đẩy vào hàng đợi và đánh thức future captcha.

### Lệnh tự đăng ký

Lúc khởi động bot gọi `setMyCommands` + `setMyDescription`, nên menu lệnh trong Telegram có sẵn, không phải bấm `/` rồi đoán:

| Lệnh | Việc |
|---|---|
| `/start`, `/help` | hướng dẫn |
| `/support [từ khoá]` | danh sách link được hỗ trợ, đầy đủ domain theo từng nền tảng |
| `/check <url>` | kiểm tra một link, không chạy bypass |
| `/ping` | thời gian hoạt động của bot và của máy, CPU, RAM, đĩa, Python, backend |
| `/status` | hàng đợi, số job, job đang chạy ở bước nào |
| `/id` | id Telegram của bạn |

Lúc khởi động bot gọi `deleteMyCommands` trước rồi mới `setMyCommands`: bot FC Mobile trước đây dùng chung token này và để lại menu `/` riêng, không xoá thì hai bộ lệnh chồng nhau. `/supported` vẫn nhận như bí danh của `/support` để tin nhắn cũ không chết.

Danh sách hỗ trợ dài hơn 4096 ký tự thì được cắt theo dòng và gửi nhiều tin, không tin nào vượt hạn mức của Telegram.

### Chạy tiếp khi kết quả vẫn là link rút gọn

Một link khoá có thể trả về một link khoá khác: link4m → linkvertise → file thật. Bot không dừng ở hop đầu. Sau mỗi kết quả:

1. Kết quả phải là URL (`isUrl`), không phải text dán.
2. Host của nó phải nằm trong danh sách hỗ trợ (`support.lookup`).
3. URL đó chưa từng chạy trong job này (chống vòng lặp).
4. Chưa quá `MAX_CHAIN_HOPS` (mặc định 3).

Đủ bốn điều kiện thì nạp lại trang, giải Turnstile mới, chạy tiếp. Dừng khi kết quả là host lạ, là text, hoặc hết lượt. Mỗi hop là một POST nên nó ăn vào hạn mức ~10/phút.

### Trạng thái trực tiếp

Mỗi job có đúng **một** tin nhắn trạng thái, được sửa tại chỗ qua từng bước — không spam một tin cho mỗi stage:

```
⏳ Bypass · bước 2/3
link4m.org → linkvertise.com
🛡 Cloudflare Turnstile · 12s
```

Các bước: `Nạp trang` → `reCAPTCHA v3` → `Cloudflare Turnstile` (đếm giây) → `Gửi yêu cầu` → `Server đang xử lý` (đếm giây) → `Cần captcha` → `Đã nộp đáp án`. Khi xong, chính tin nhắn đó được sửa thành kết quả kèm đường đi `link4m.org → linkvertise.com → mediafire.com`. Sửa tin nhắn bị giới hạn tần suất nên có throttle 2,5 s; lần sửa cuối không bao giờ bị chặn.

### Kiểm tra link hỗ trợ

Bot **không chặn link nào**. Danh sách domain chỉ dùng để: hiện nhãn trong tin nhắn, trả lời `/check`, và quyết định có chạy tiếp hop sau hay không. Mọi link gửi tới đều được đẩy vào hàng đợi và thử, vì server mới là bên quyết định nó xử lý được gì — trang `/supported` tự ghi "paste it anyway — it often still works".

`vnbypass/support.py` so host đã chuẩn hoá (bỏ `www.`, lowercase) với bảng domain, khớp chính xác hoặc khớp hậu tố (`a.b.link4m.org` khớp `link4m.org`).

Danh sách sinh từ HTML của `https://vnbypass.com/supported` (90 domain, trang tự ghi "72 domains" — con số của trang đã cũ so với chính markup của nó):

```
python tools/refresh_supported.py
```

## 5. Deploy lên GitHub

1. Tạo bot với [@BotFather](https://t.me/BotFather), lấy token.
2. Đẩy repo này lên GitHub (public hay private đều chạy; xem mục 6 về phút Actions).
3. **Settings → Secrets and variables → Actions**
   - Secret `TELEGRAM_BOT_TOKEN`: token vừa lấy.
   - Secret `PROXY_URL` (tuỳ chọn): `http://user:pass@host:port`. Bỏ trống nếu IP của runner qua được Turnstile.
   - Variable `ALLOWED_USERS` (tuỳ chọn): danh sách id Telegram, cách nhau dấu phẩy. Bỏ trống = mở cho mọi người. Lấy id bằng lệnh `/id` sau khi bot chạy.
4. **Actions → vnbypass-bot → Run workflow** để chạy lần đầu. Lần đầu mất thêm ~2 phút tải camoufox 1.3 GB; các lần sau lấy từ cache.
5. Nhắn link cho bot.

Workflow dùng `cron: */15` + `concurrency` (một job chạy, một job chờ). Mỗi job sống tối đa 5h40m rồi thoát; job chờ kế tiếp vào ngay. Không cần PAT, không cần webhook, không cần server.

## 6. Biến môi trường

| Biến | Mặc định | Ý nghĩa |
|---|---|---|
| `TELEGRAM_BOT_TOKEN` | — | bắt buộc |
| `ALLOWED_USERS` | trống | id Telegram được phép, cách nhau `,` |
| `PROXY_URL` | trống | proxy cho camoufox, `http://user:pass@host:port` |
| `BROWSER_BACKEND` | `camoufox` | `camoufox` / `chromium` / `firefox`. Chỉ camoufox qua được Turnstile trên runner |
| `WEBAPP_URL` | `webapp/URL` | URL của Mini App; đặt biến repo để khỏi commit lại khi tunnel đổi |
| `CAMOUFOX_HEADLESS` | `virtual` | `virtual` (Xvfb) / `true` / `false` |
| `CAMOUFOX_OS` | trống | ghim fingerprint vào một HĐH: `windows` / `macos` / `linux`. Để trống thì fpgen tự chọn. Không truyền danh sách nhiều HĐH — fpgen bản đang cài ném `InvalidConstraints` |
| `CAMOUFOX_GEOIP` | `0` | `1` = khớp timezone/locale theo IP proxy (cần `camoufox[geoip]`) |
| `MIN_SUBMIT_INTERVAL` | `6` | giây tối thiểu giữa hai lần submit, toàn cục |
| `USER_COOLDOWN` | `20` | giây mỗi người phải chờ giữa hai link |
| `MAX_RUNTIME_MINUTES` | `340` | tự thoát trước khi runner cắt ở 350 phút |
| `JOB_TIMEOUT_SECONDS` | `720` | chờ tối đa cho một job (trang web chờ 12 phút) |
| `TURNSTILE_TIMEOUT_SECONDS` | `90` | chờ token Turnstile |
| `QUEUE_SIZE` | `8` | số job xếp hàng |
| `MAX_CHAIN_HOPS` | `3` | số lần tự chạy tiếp khi kết quả vẫn là link rút gọn |

`/ping` đọc `/proc/cpuinfo`, `/proc/meminfo`, `/proc/uptime` khi có, và lùi về `os`/`platform`/`shutil` khi không có — cùng một báo cáo chạy được trên runner, VPS và laptop.

## 7. Giới hạn thật

- **Rate limit server**: ~10 POST / 60 giây / IP. Bot xếp hàng một job/lần, giãn cách 6 giây, và khi gặp 429 thì đọc số phút trong message rồi nghỉ đúng bằng đó. Runner GitHub dùng chung dải IP, nên 429 có thể đến sớm hơn dự đoán.
- **Một job một lúc**: Turnstile token dùng một lần và mỗi job cần một trang mới. Chạy song song nghĩa là nhiều trình duyệt, ~700 MB RAM mỗi cái.
- **Phút Actions**: repo public = không giới hạn. Repo private = 2000 phút/tháng, mà chạy liên tục tốn ~10.000 phút/tháng — bot sẽ chết giữa tháng. Private thì giảm `MAX_RUNTIME_MINUTES` hoặc dùng runner tự host.
- **Schedule 60 ngày**: GitHub tắt workflow theo lịch nếu repo không có commit trong 60 ngày. Commit lẻ một lần mỗi tháng, hoặc bật lại tay trong tab Actions.
- **Captcha trong job**: các loại `text_image`, `grid3x3`, `relational`, `oddoneout`, `iconrush`, `spatial`, `order` được gửi ảnh về chat và nhận đáp án. Job gửi từ Mini App cũng hỏi captcha trong chat riêng của người dùng, thay vì bỏ qua như trước. `countshapes`, `pointclick`, `recaptcha`, `recaptcha_iframe` không hiển thị được trong chat nên bot gửi `skip` để server phát challenge mới; quá 3 lần thì bỏ job.

## 8. Đã kiểm chứng gì

Chạy được trên máy này:

- Tầng Rust: 19 unit test (`cargo test --manifest-path rust/Cargo.toml`) cho chia tin nhắn dài, escape HTML, thanh tiến trình, định dạng thời gian/dung lượng, parse kết quả worker, base64 captcha và so khớp host.
- Thuật toán ký: JS trong `vnbypass/js.py` chạy dưới Node với `fetch` giả lập, tạo ra đúng `X-Web-Sig` và đúng body của request đã bắt trong HAR.
- Endpoint: `/api/web/challenge` trả 200 với UA trình duyệt và 403 với UA `python-requests`; chữ ký sai → `Invalid or expired request session`; challenge dùng lại → hết hạn; URL sai → 400; sai Turnstile → `Browser verification failed`; quá tần suất → 429.
- Toàn bộ tầng Python: kiểm tra hỗ trợ, chuẩn hoá link, format tin nhắn, hàng đợi, cooldown, định tuyến lệnh, future captcha, multipart Telegram, payload `setMyCommands`, và vòng đời job (success / captcha→answer / skip ceiling / 429 / 400 / mất trang khi poll / nạp lại trang mỗi job) — chạy với trang giả.
- Turnstile: uBlock Origin đi kèm camoufox bị loại khỏi launch options; widget của trang không bị xoá rồi render lại (làm vậy Cloudflare trả `600010`); hook `requestfailed` ghi lại request bị chặn.
- Danh sách site: workflow `Refresh supported sites` chạy cron mỗi giờ, fetch `https://vnbypass.com/supported`, regenerate `vnbypass/supported.py` và commit nếu có thay đổi. Bot được restart ngay sau đó để đọc danh sách mới. `/support` và `/check` không chèn link web — toàn bộ nội dung nằm trong tin nhắn.

- Userscript, chạy thật trong jsdom với HTML trang đã lưu và `fetch` giả lập: 21 case cho luồng một hop (nút nổi, mục menu, mở bảng, chuẩn hoá link, chữ ký khớp `X-Web-Sig` tính độc lập, captcha `text_image` hiện ảnh, nút Xác nhận bật/ tắt đúng, nộp đáp án, kết quả + đường đi + lịch sử) và 13 case cho lưới + chuỗi 2 hop (9 ô, đáp án `{"answer":[0,2]}` đúng thứ tự 0-based, hop 2 dùng token mới và URL linkvertise, đường đi 3 host, "2 bước").
- Userscript, phần ký: `b64url` + HMAC-SHA256 tách từ chính file `.user.js` rồi chạy với fixture HAR — ra đúng envelope và đúng chữ ký `cba08b05…86bb`.
- Chuỗi bypass và trạng thái trực tiếp: 1 hop, 2 hop, chạm trần `MAX_CHAIN_HOPS`, chống vòng lặp, dừng khi lỗi, retry sau 429, restart trình duyệt khi lỗi transport, một tin nhắn trạng thái duy nhất, câu chữ từng stage, `/status` hiện job đang chạy — 27 case, tất cả pass.

Chạy thật trên GitHub Actions (6 run liên tiếp, workflow `Diagnose` với input `url`, cả 6 success):

```
status  : success
elapsed : 0.00s
engine  : link4m
result  : https://www.mediafire.com/file/l79vmwr1tlkh6c/ACE•CHEATVIP_3.2.18_1796286208.ipa/file
```

Đúng link mà request trong HAR trả về. Trước đó cùng workflow xác nhận camoufox lấy token Turnstile 666 ký tự, chromium bị từ chối `600010`, firefox không xong.

Chẩn đoán lặp lại được bất cứ lúc nào: **Actions → Diagnose → Run workflow**, điền `url` để chạy bypass thật, bỏ trống để chỉ kiểm Turnstile.

## 9. Khi log báo lỗi

| Log | Nghĩa | Sửa |
|---|---|---|
| `turnstile produced no token in 90s` + `blocked: [... ERR_NAME_NOT_RESOLVED brunhild...]` | alias IPv4 mất, hoặc `/etc/hosts` không ghi được | chạy `sudo python -m vnbypass.hosts`; thêm host AAAA-only mới vào `vnbypass/hosts.py` |
| `turnstile produced no token in 90s` + `error: '600010'` | Render bị render đè, api.js nạp lại hai lần, hoặc có `page.route` | giữ `data-rendered='1'` sau render; hop đầu không `_load()` lại; bỏ mọi `page.route` |
| `Blocked ... third party from extracting canvas data` | ETP bật lại | kiểm `TURNSTILE_PREFS` trong `vnbypass/client.py` |
| `Accessing TypedArray data over Xrays` | code chạy qua `page.evaluate` thay vì `_eval_main` | dùng `_eval_main` cho mọi JS đụng tới crypto |
| `turnstile produced no token` không kèm gì lạ | Cấu hình hai path khác nhau, hoặc route vẫn còn | đối chiếu `ClientConfig` của `probe.py` và `tools/camoufox_worker.py`; chặn ads bằng `/etc/hosts`, không dùng route |
| `CannotFindXvfb` | thiếu xvfb | `sudo apt-get install -y xvfb` (workflow đã làm) |
| `429` liên tục | IP bị giới hạn | tăng `MIN_SUBMIT_INTERVAL`, hoặc dùng proxy |
| `another poller is running` | hai instance cùng token | kiểm tra `concurrency` trong workflow |
| `browser restart failed` | camoufox chết | job kế tiếp tự dựng lại; xem log trên để biết lý do |
