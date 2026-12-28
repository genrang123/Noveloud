# Giới thiệu Noveloud

Video có hai bản tiếng Việt và tiếng Anh. Mỗi bản dài 37,5 giây, khung ngang 1920 × 1080, 30 hình/giây. Dự án Remotion này dùng bộ phụ thuộc riêng và có sẵn các tệp âm thanh. Để dựng lại, bạn chỉ cần chạy các lệnh sau trong `intro-video` với Node.js 22.13 trở lên thuộc dòng 22 và npm.

```sh
npm ci
npm run dev
```

Chọn `Noveloud` (tiếng Việt) hoặc `NoveloudEN` (tiếng Anh) trong Remotion Studio để xem trước. Để kiểm tra và xuất bản dựng, mở cửa sổ dòng lệnh thứ hai trong cùng thư mục.

```sh
npm run lint
npm run render
npm run render:en
npm run gif
```

| Ngôn ngữ | Video H.264 và âm thanh AAC | Phụ đề rời |
|---|---|---|
| Tiếng Việt | `out/Noveloud.mp4` | `out/Noveloud.vi.srt` |
| Tiếng Anh | `out/Noveloud.en.mp4` | `out/Noveloud.en.srt` |

## Chỉnh sửa

`src/Composition.tsx` đặt thời điểm bắt đầu và kết thúc của từng cảnh, lời đọc, nhạc và chuyển cảnh. `src/Root.tsx` đặt thời lượng cả phim. `src/Scenes.tsx` chứa chữ, hình bìa và các cảnh minh họa. `src/Coast.tsx` vẽ hải đăng, mặt biển và tia sáng theo từng khung hình. Các chi tiết đồ họa này được điều khiển trong mã. `src/peaks.json` và `src/peaks-en.json` lưu biên độ của hai câu mở đầu, mỗi câu chia thành 62 đoạn.

Phụ đề trong `vi.json` và `en.json` dùng đơn vị mili giây và được xuất bằng `@remotion/captions`. Nếu thay lời hoặc đổi nhịp dựng, hãy sửa phụ đề tương ứng. Chạy `node subtitles.mjs vi` hoặc `node subtitles.mjs en` để xuất riêng phụ đề.

`npm run gif` cần FFmpeg và Python có Pillow. Lệnh lấy các đoạn ngắn từ bản tiếng Anh mới dựng và loại nhiễu nhỏ giữa các khung hình để cập nhật `docs/images/storyaudiobook-en.gif` (960 × 540, 14,4 giây). Giữ tên tệp này để các liên kết README hiện có tiếp tục hoạt động. Bản GIF cũ được giữ trong `.scratch/noveloud/originals`.

## Tạo lại hai câu giới thiệu thương hiệu

Hai câu có tên Noveloud dùng lại quy trình tổng hợp cục bộ ban đầu: VieNeu với giọng Cường cho tiếng Việt, OmniVoice với cùng seed và giọng tham chiếu cho tiếng Anh. Không gọi dịch vụ đọc trực tuyến. Chỉ `public/brand.wav` và `public/en/brand.wav` thay đổi; mỗi câu giữ khung thời gian 133 hình (4,433 giây). Các câu khác và nhạc nền giữ nguyên.

Chạy từ gốc kho mã khi đã có model và hai môi trường Python cục bộ:

```powershell
./runtime/venv/Scripts/python.exe intro-video/scripts/rebrand_audio.py vi
./runtime/omnivoice/Scripts/python.exe intro-video/scripts/rebrand_audio.py en
```

Script giữ bản thu thô mới và bản sao hai tệp âm thanh cũ trong `.scratch/noveloud`. Nếu bản thu thô mới đã tồn tại, script dừng để bảo toàn nó; dùng `--master-only` để chỉ tạo lại âm thanh đã cân mức. Biểu tượng trong phim đọc trực tiếp từ `public/icon.png`. Vùng thương hiệu nhỏ trong ảnh Studio được phủ trong composition, không sửa ảnh chụp gốc.

Kho mã: [genrang123/Noveloud](https://github.com/genrang123/Noveloud).

## Tư liệu

- Ảnh Studio lấy từ `docs/images`. Biểu tượng, bìa *Trạm đèn ven biển* và phông Playfair lấy từ `docs/landing`. Phông Nunito lấy từ tài nguyên web của Noveloud. Giấy phép phông chữ nằm trong `public`.
- Bản tiếng Anh dùng hai giọng tạo bằng OmniVoice. Mẫu [The Letter in the Bottle](../docs/landing/the-letter.mp3) trên [trang tiếng Anh](../docs/index.html?lang=en) dùng cùng lời kể và câu thoại mở đầu. Ảnh Studio chụp từ thư viện minh họa với nguyên tác tiếng Anh và bản dịch tiếng Pháp.
- Trong bản tiếng Việt, cảnh mở đầu là đoạn viết thêm dựa trên *Lá thư trong chai*. Giọng người kể được tổng hợp bằng VieNeu, giọng người viết thư được tạo bằng chế độ thiết kế giọng của OmniVoice. Nhạc nền và tiếng biển được tổng hợp cho video này.
- Video minh họa quy trình bằng ảnh giao diện và đồ họa chuyển động. Khi tạo sách, người dùng cần cấu hình kết nối AI và bộ giọng phù hợp. Xem [hướng dẫn Noveloud](../README.md) để biết yêu cầu cài đặt và điều khoản của các thành phần liên quan.
