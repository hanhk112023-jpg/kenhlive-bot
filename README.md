# FC Mobile Telegram Bot (Rust)

Bot Telegram viết bằng Rust, không dùng lệnh gạch chéo. Người dùng chỉ nhắn tự nhiên bằng tiếng Việt, bot tự hiểu vị trí, ngân sách mảnh, OVR, lối chơi và trạng thái Garena để tìm thẻ, phân tích và phán nên lấy hay không.

## Cách bot hoạt động

- Trò chuyện trực tiếp với AI bằng tiếng Việt tự nhiên cho mọi chủ đề, không cần bất kỳ lệnh `/` nào (bot tự xoá menu lệnh `/` khi khởi động).
- Gửi ảnh bất kỳ (ảnh thường, ảnh gửi dạng file giữ nguyên chất lượng, hoặc reply vào ảnh cũ) để hỏi AI đọc, dịch, giải thích hoặc phân tích thẻ FC Mobile.
- Tìm thẻ theo tên, vị trí, OVR, ngân sách mảnh và lối chơi như tốc độ, rê bóng, tì đè, đánh đầu, thể lực, dứt điểm, chuyền.
- Chấm điểm theo chỉ số, PlayStyle cấp 1/2/3, kỹ năng ẩn, sao kỹ thuật/chân yếu, tốc độ, rê, thể chất, đánh đầu và thể lực; không chọn chỉ theo OVR hay sút.
- Trình bày mỗi thẻ đủ OVR, giá mảnh, PlayStyle cấp số, kỹ năng ẩn, sao, tốc độ, rê, thể chất, đánh đầu, thể lực và điểm yếu nếu có.
- Sau phần thẻ, bot phân tích điểm mạnh, rủi ro và phán nên lấy, đáng cân nhắc hay chưa nên chốt.
- Giá mảnh là tham khảo. Còn đổi mảnh được hay không chỉ tính theo trạng thái Garena đã xác nhận.

Ví dụ nhắn tự nhiên:

- Trò chuyện, hỏi đáp, dịch thuật hoặc gửi ảnh kèm câu hỏi (hoặc chỉ gửi ảnh).
- `tiền đạo nào còn đổi mảnh được`
- `tìm ST 122-123 thiên tốc độ`
- `Ronaldo BDR có nên lấy không`
- `hậu vệ phải tốt nhất dưới 3000 mảnh`
- `so sánh Ronaldo với thẻ mẫu ST`
- `lưu Ronaldo vào yêu thích`, `danh sách yêu thích`, `bỏ yêu thích Ronaldo`, `so sánh yêu thích`.
- Gửi link thẻ FCMHub (có thể kèm câu hỏi) để bot nhập thẻ và phân tích ngay.
- Dưới mỗi câu trả lời có thẻ, bot hiện nút bấm: ⭐ Yêu thích / 🔎 Phân tích.
- Admin có thể nhắn `xác nhận Ronaldo BDR còn đổi mảnh` để lưu trạng thái Garena (cần đặt `ADMIN_CHAT_ID`; nhắn `chat id của mình` cho bot để biết chat id).

## Cấu trúc mã nguồn

`src/main.rs` chỉ còn điểm vào; logic nằm trong các module: `models`, `db` (SQLite), `text` (chuẩn hoá tiếng Việt, log, che bí mật), `intent` (hiểu câu hỏi), `scoring`, `render`, `answer`, `fcmhub`, `tools` + `llm` (AI), `handler`, `telegram`, `http`. Mỗi module có unit test riêng (`cargo test`).

## Cấu hình (biến môi trường)

Xem `.env.example`. Ngoài các biến AI/DB có sẵn:

| Biến | Ý nghĩa |
| --- | --- |
| `ADMIN_CHAT_ID` | Chỉ chat này được `xác nhận ... đổi mảnh`. **Nếu không đặt, không ai trên Telegram xác nhận được** (CLI cục bộ vẫn dùng được). |
| `AI_VISION_MODEL` | Model riêng cho câu hỏi có ảnh (mặc định dùng `AI_REASONING_MODEL` / `nvidia/nemotron-3.5-super-vl-120b-a12b`). |
| `AI_MAX_TOKENS` | Giới hạn token trả lời AI (mặc định `4096` để model thinking không bị cắt cụt). |
| `RATE_LIMIT_PER_MIN` | Số tin tối đa mỗi phút mỗi chat (mặc định 10, `0` = tắt, admin được miễn). |
| `AI_TIMEOUT_SECS` | Timeout gọi AI (mặc định 90s). |
| `TELEGRAM_API_BASE` | Trỏ tới máy chủ Telegram giả khi kiểm thử (mặc định `https://api.telegram.org`). |

## Độ tin cậy

- Mọi HTTP có timeout; `getUpdates` lỗi thì tự thử lại với backoff 1→60s; một tin gây lỗi không làm sập bot.
- Token bot/API key được che (`***`) trong mọi log (lỗi `ureq` vốn chứa nguyên URL kèm token).
- AI lỗi tạm thời được thử lại 1 lần; lỗi liên tiếp 3 lần thì bot dùng AI nội bộ 60 giây (circuit breaker) thay vì bắt người dùng chờ timeout.
- SQLite dùng một kết nối chung; history chỉ `INSERT` từng dòng, thẻ import được `UPSERT` từng thẻ (trước đây mỗi tin nhắn xoá-ghi lại toàn bộ bảng).

## Dữ liệu

- `data/bot.sqlite3`: SQLite thay JSON. Các bảng gồm `cards`, `playstyles`, `traits`, `alt_positions`, `availability` và `history`. Bản đóng gói đã migrate Ronaldo BDR 27 và 8 thẻ mẫu vào SQLite.
- History lưu trong bảng `history` theo từng chat, giữ trong ngân sách khoảng 100.000 token ước tính. Bot dùng các tin gần nhất để hiểu câu nối tiếp như “con đó có nên lấy không” hoặc “so với con trước”.
- AI ngoài mặc định dùng NVIDIA API tại `https://integrate.api.nvidia.com/v1`. Model mặc định là `nvidia/nemotron-3.5-super-vl-120b-a12b` cho cả trả lời thường và suy luận sâu. Bot để thinking `medium` cho câu thường để phản hồi nhanh, và tự chuyển thinking `high` khi câu hỏi cần phân tích/so sánh/phán. Bot gửi system prompt, lịch sử gần nhất trong ngân sách 100k token và dữ liệu thẻ đã truy xuất cho AI; AI bị ràng buộc chỉ dùng dữ liệu thẻ được cung cấp. Nếu không cấu hình API key, bot dùng AI nội bộ trong Rust và vẫn dùng history để hiểu ngữ cảnh gần.
- FCMHub chưa có API công khai trong lần kiểm tra 02/12/2026. Bot không quét hàng loạt FCMHub. Khi người dùng gửi link thẻ, bot đọc một trang thẻ và trích chỉ số, PlayStyle kèm cấp, kỹ năng ẩn, sao kỹ thuật/chân yếu, đánh đầu, thể lực (Sức Bền) và giá mảnh ở mục Giá mua; nếu trang chặn truy cập hoặc thiếu trường, bot báo thiếu thay vì tự bịa. Trạng thái còn đổi mảnh được hay không vẫn lấy theo Garena do admin xác nhận, không lấy theo FCMHub.

## Chạy thử không cần Telegram

```bash
cargo run -- --ask "tien dao nao con doi manh duoc"
cargo run -- --ask "Ronaldo BDR co nen lay khong"
cargo run -- --ask "hau ve phai tot nhat duoi 3000 manh"
```

## Chạy bot Telegram

Tạo bot bằng BotFather, lấy token của riêng bạn và chạy:

```bash
TELEGRAM_BOT_TOKEN="token-cua-ban" ADMIN_CHAT_ID="chat-id-admin" cargo run --release
```

Muốn bật AI NVIDIA:

```bash
TELEGRAM_BOT_TOKEN="token-cua-ban" ADMIN_CHAT_ID="chat-id-admin" NVIDIA_API_KEY="api-key-cua-ban" cargo run --release
```

Có thể đổi model bằng `AI_MODEL` và `AI_REASONING_MODEL`, đổi endpoint bằng `AI_BASE_URL`, đổi file DB bằng `DB_PATH`. Với Nemotron Super VL, `AI_THINKING_MODE=auto` là mặc định: câu thường dùng medium, câu phân tích/so sánh/phán dùng high; có thể ép bằng `AI_THINKING_MODE=medium`, `high` hoặc `off`. Không gửi token bot hoặc API key vào chat. `ADMIN_CHAT_ID` dùng để giới hạn việc xác nhận trạng thái Garena.

## Test

```bash
cargo test
```


## Chạy 24/7 trên GitHub Actions

Workflow `.github/workflows/bot.yml` chạy bot bằng long polling, có `concurrency` để chỉ một tiến trình bot hoạt động, build release, chạy tối đa khoảng 340 phút mỗi lượt và lịch chạy lại mỗi 30 phút để lượt sau nối tiếp khi lượt trước kết thúc. SQLite được khôi phục/lưu bằng Actions cache để giữ history, thẻ đã import, trạng thái Garena và offset Telegram.

Cần tạo GitHub Secrets trong repo: `TELEGRAM_BOT_TOKEN`, `NVIDIA_API_KEY`, và tuỳ chọn `ADMIN_CHAT_ID`. Không commit token vào repo. GitHub Actions không phải máy chủ 24/7 tuyệt đối: lịch cron có thể trễ và job bị giới hạn thời gian, nên thiết kế này là vòng chạy nối tiếp tốt nhất trên Actions, không bảo đảm không có khoảng hở ngắn.

## Chạy 24/7 bằng Docker (khuyên dùng nếu có VPS)

```bash
cp .env.example .env   # điền TELEGRAM_BOT_TOKEN, ADMIN_CHAT_ID, NVIDIA_API_KEY
docker compose up -d --build
docker compose logs -f
```

SQLite nằm trong volume `bot-data` nên không mất dữ liệu khi cập nhật bot.

## AI tools và nguồn dữ liệu trực tiếp

Bot nhận trò chuyện tự nhiên, ảnh (ảnh thường, ảnh gửi dạng file, hoặc reply vào ảnh cũ) và câu hỏi FC Mobile. Khi bật AI ngoài, AI có các công cụ:

- `get_power_rankings`: đọc trực tiếp bảng xếp hạng cộng đồng (`Top 20`, `Top 5 tầm trung`, `Top 5 giá rẻ`) trên các trang công khai được phép của `fcmobileforum.com` (tuân thủ `robots.txt`), ghép với chỉ số chi tiết trong SQLite.
- `search_live_players`: lấy trực tiếp thẻ mới nhất từ `fcmobileforum.com/players` và RenderZ API (nếu mạng không bị chặn), kết hợp kho thẻ thật FC Mobile 27 đã đồng bộ trong SQLite (`data/bot.sqlite3` / `data/seed_cards.json`, cập nhật qua `cargo run -- --sync-renderz`).
- `get_redeem_codes`: đọc danh sách mã quà tặng / redeem code FC Mobile đang hoạt động trực tiếp từ `fcmobileforum.com/fcmobile-redeem-codes`.
- `search_cards` & `get_card`: tra dữ liệu SQLite nội bộ và trạng thái đổi mảnh Garena đã xác nhận.
- `search_fcmhub`: đọc trang link thẻ `vn.fcmhub.com` do người dùng gửi (có thể bị Cloudflare chặn).

Giá coin hay giá mảnh chỉ là tham khảo; còn đổi mảnh được ở Garena hay không chỉ kết luận theo trạng thái Garena do admin xác nhận.
