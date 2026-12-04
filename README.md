# FC Mobile Telegram Bot (Rust)

Bot Telegram viết bằng Rust, không dùng lệnh gạch chéo. Người dùng nhắn tự nhiên bằng tiếng Việt hoặc gửi ảnh trực tiếp để trò chuyện với AI, phân tích đội hình và đánh giá cầu thủ **FC Mobile bản Quốc tế (Global)**.

## Cách bot hoạt động

- Trò chuyện trực tiếp với AI bằng tiếng Việt tự nhiên cho mọi chủ đề, không cần lệnh `/` (bot tự xoá menu lệnh `/` khi khởi động).
- Gửi ảnh bất kỳ (ảnh đội hình, ảnh thẻ, ảnh thường, ảnh gửi dạng file, hoặc reply vào ảnh cũ): bot tự tách ảnh lớn thành toàn cảnh + 4 vùng phóng to 2×2 để đọc chính xác từng tên cầu thủ và OVR trước khi phân tích.
- Trình bày đẹp bằng Telegram HTML (`parse_mode: "HTML"`, có fallback văn bản thuần): tiêu đề in đậm rõ ràng, danh sách gọn gàng, không vỡ bảng trên điện thoại.
- Tìm & chấm điểm cầu thủ theo vị trí chính/phụ, OVR gốc, PlayStyle cấp 1/2/3, kỹ năng ẩn, sao kỹ thuật/chân yếu, tốc độ, dứt điểm, chuyền, rê bóng, phòng ngự, thể chất, đánh đầu và thể lực (không còn phần mảnh đổi / Garena).

Ví dụ nhắn tự nhiên:

- Trò chuyện, hỏi đáp, dịch thuật hoặc gửi ảnh kèm câu hỏi (hoặc chỉ gửi ảnh).
- `ST ngon nhất hiện tại`
- `tìm ST 123+ thiên tốc độ`
- `so sánh Mbappé với Ronaldo`
- `Có mã redeem code FC Mobile nào đang dùng được không?`
- `lưu Ronaldo vào yêu thích`, `danh sách yêu thích`, `bỏ yêu thích Ronaldo`, `so sánh yêu thích`.
- Gửi link thẻ FCMHub (có thể kèm câu hỏi) để bot nhập thẻ và phân tích ngay.
- Dưới mỗi câu trả lời có thẻ, bot hiện nút bấm: ⭐ Yêu thích / 🔎 Phân tích.

## Cấu trúc mã nguồn

`src/main.rs` là điểm vào; logic nằm trong các module: `models`, `db` (SQLite), `text` (chuẩn hoá tiếng Việt, log, che bí mật), `format` (Markdown → Telegram HTML), `intent`, `scoring`, `render`, `answer`, `vision` (tách vùng phóng to 2×2), `fcmforum`, `fcmhub`, `renderz`, `tools` + `llm` (AI), `handler`, `telegram`, `http`. Mỗi module có unit test riêng (`cargo test`).

## Cấu hình (biến môi trường)

Xem `.env.example`. Các biến chính:

| Biến | Ý nghĩa |
| --- | --- |
| `ADMIN_CHAT_ID` | Chat ID được miễn giới hạn tốc độ (nhắn `chat id của mình` cho bot để lấy). |
| `AI_VISION_MODEL` | Model riêng cho câu hỏi có ảnh (mặc định dùng `AI_REASONING_MODEL` / `nvidia/nemotron-3.5-super-vl-120b-a12b`). |
| `AI_MAX_TOKENS` | Giới hạn token trả lời AI (mặc định `8192` để thinking không bị cắt cụt). |
| `RATE_LIMIT_PER_MIN` | Số tin tối đa mỗi phút mỗi chat (mặc định 10, `0` = tắt, admin được miễn). |
| `AI_TIMEOUT_SECS` | Timeout gọi AI (mặc định 90s). |
| `TELEGRAM_API_BASE` | Trỏ tới máy chủ Telegram giả khi kiểm thử (mặc định `https://api.telegram.org`). |

## Độ tin cậy

- Mọi HTTP có timeout; `getUpdates` lỗi thì tự thử lại với backoff 1→60s; một tin gây lỗi không làm sập bot.
- Token bot/API key được che (`***`) trong mọi log (lỗi `ureq` vốn chứa nguyên URL kèm token).
- AI lỗi tạm thời được thử lại 1 lần; lỗi liên tiếp 3 lần thì bot dùng AI nội bộ 60 giây (circuit breaker) thay vì bắt người dùng chờ timeout.
- SQLite dùng một kết nối chung; history chỉ `INSERT` từng dòng, thẻ import được `UPSERT` từng thẻ.

## Chạy thử không cần Telegram

```bash
cargo run -- --ask "ST ngon nhất hiện tại"
cargo run -- --ask "so sánh Mbappé với Ronaldo"
cargo run -- --ask-image /duong/dan/doi-hinh.png "phân tích đội hình này giúp mình"
```

## Chạy bot Telegram

```bash
TELEGRAM_BOT_TOKEN="token-cua-ban" NVIDIA_API_KEY="api-key-cua-ban" cargo run --release
```

Có thể đổi model bằng `AI_MODEL` và `AI_REASONING_MODEL`, đổi endpoint bằng `AI_BASE_URL`, đổi file DB bằng `DB_PATH`. Với Nemotron Super VL, `AI_THINKING_MODE=auto` là mặc định: phân tích chữ dùng high, chat thường và ảnh (với 4 vùng phóng to) dùng medium để nhanh và chính xác.

## Test

```bash
cargo test
```

## Chạy 24/7 trên GitHub Actions

Workflow `.github/workflows/bot.yml` chạy bot bằng long polling, có `concurrency` để chỉ một tiến trình bot hoạt động, build release, chạy tối đa khoảng 340 phút mỗi lượt và lịch chạy lại mỗi 30 phút để lượt sau nối tiếp khi lượt trước kết thúc. Cần tạo GitHub Secrets trong repo: `TELEGRAM_BOT_TOKEN`, `NVIDIA_API_KEY`, và tuỳ chọn `ADMIN_CHAT_ID`.

## Chạy 24/7 bằng Docker

```bash
cp .env.example .env
docker compose up -d --build
docker compose logs -f
```

## AI tools và nguồn dữ liệu trực tiếp

Bot tập trung dữ liệu FC Mobile bản Quốc tế (Global), không dùng mảnh đổi hay Garena:

- `get_power_rankings`: đọc trực tiếp bảng xếp hạng thực chiến (`Top 20`, `Top 5 tầm trung`, `Top 5 giá rẻ`) trên các trang công khai được phép của `fcmobileforum.com` (tuân thủ `robots.txt`), ghép với chỉ số chi tiết trong SQLite.
- `search_live_players`: lấy trực tiếp thẻ mới nhất từ `fcmobileforum.com/players` và RenderZ API (nếu mạng không bị chặn), kết hợp kho thẻ thật đã đồng bộ trong SQLite (`data/bot.sqlite3` / `data/seed_cards.json`).
- `get_redeem_codes`: đọc danh sách mã quà tặng / redeem code FC Mobile đang hoạt động trực tiếp từ `fcmobileforum.com/fcmobile-redeem-codes`.
- `search_cards` & `get_card`: tra dữ liệu chi tiết trong SQLite nội bộ (vị trí phụ, OVR gốc, chỉ số, PlayStyle, kỹ năng ẩn).
