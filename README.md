# FC Mobile Telegram Bot (Rust)

Bot Telegram viết bằng Rust, không dùng lệnh gạch chéo. Người dùng chỉ nhắn tự nhiên bằng tiếng Việt, bot tự hiểu vị trí, ngân sách mảnh, OVR, lối chơi và trạng thái Garena để tìm thẻ, phân tích và phán nên lấy hay không.

## Cách bot hoạt động

- Tìm thẻ theo tên, vị trí, OVR, ngân sách mảnh và lối chơi như tốc độ, rê bóng, tì đè, đánh đầu, thể lực, dứt điểm, chuyền.
- Chấm điểm theo chỉ số, PlayStyle cấp 1/2/3, kỹ năng ẩn, sao kỹ thuật/chân yếu, tốc độ, rê, thể chất, đánh đầu và thể lực; không chọn chỉ theo OVR hay sút.
- Trình bày mỗi thẻ đủ OVR, giá mảnh, PlayStyle cấp số, kỹ năng ẩn, sao, tốc độ, rê, thể chất, đánh đầu, thể lực và điểm yếu nếu có.
- Sau phần thẻ, bot phân tích điểm mạnh, rủi ro và phán nên lấy, đáng cân nhắc hay chưa nên chốt.
- Giá mảnh là tham khảo. Còn đổi mảnh được hay không chỉ tính theo trạng thái Garena đã xác nhận.

Ví dụ nhắn tự nhiên:

- `tiền đạo nào còn đổi mảnh được`
- `tìm ST 122-123 thiên tốc độ`
- `Ronaldo BDR có nên lấy không`
- `hậu vệ phải tốt nhất dưới 3000 mảnh`
- `so sánh Ronaldo với thẻ mẫu ST`
- Gửi link thẻ FCMHub để bot nhập từng thẻ.
- Admin có thể nhắn `xác nhận Ronaldo BDR còn đổi mảnh` để lưu trạng thái Garena.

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
