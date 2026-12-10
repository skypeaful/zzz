# B1 Archiver Viewer (Rust + Android arm64-v8a)

Ứng dụng xem, tìm kiếm, giải nén và chỉnh sửa file `.b1` trên Android với lõi xử lý viết bằng **Rust** (`libb1core.so`) và giao diện Android nhẹ (không Compose/Material3 bloat).

## Tính năng chính
- **Lõi Rust (`rust-core`)**: Streaming I/O (`BufReader` + `Seek`) xử lý file `.b1` dung lượng lớn (nhiều GB) mà không nạp toàn bộ vào RAM.
- **File Browser tích hợp**: Duyệt bộ nhớ máy, nhận diện và mở trực tiếp file `.b1`.
- **File Association mặc định**: Đăng ký `ACTION_VIEW` cho đuôi `.b1` và MIME `application/x-b1` để mở từ bất kỳ trình quản lý file nào.
- **Tìm kiếm nhanh & giữ danh sách**: Tìm kiếm tên file tức thì trong Rust; danh sách kết quả được giữ cố định cho đến khi bấm **Xoá list** hoặc mở file `.b1` khác.
- **Extract Here / Extract To**: Giải nén ngay tại thư mục hiện tại hoặc chọn thư mục đích.
- **Add File / Delete File**: Thêm file mới (nén LZMA hoặc Store) và xoá file trong `.b1` có sẵn bằng cơ chế ghi tạm an toàn (atomic rebuild) mà không cần giải nén lại các file không thay đổi.
- **GitHub Actions sẵn sàng**: Tự động build `libb1core.so` (`aarch64-linux-android`) và đóng gói APK `arm64-v8a`.

## Cách build APK bằng GitHub Actions
1. Tạo repository mới trên GitHub và đẩy toàn bộ thư mục dự án này lên nhánh `main`.
2. Mở tab **Actions** → workflow **Build B1 Archiver APK (arm64-v8a)** sẽ tự chạy (hoặc bấm **Run workflow**).
3. Sau khi hoàn tất (~3–5 phút), tải file APK trong mục **Artifacts → `b1-archiver-arm64-v8a-apk`**.
