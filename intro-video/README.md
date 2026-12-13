# Giới thiệu StoryAudiobook

Video có hai bản tiếng Việt và tiếng Anh. Mỗi bản dài 37,5 giây, khung ngang 1920 × 1080, 30 hình/giây. Dự án Remotion này dùng bộ phụ thuộc riêng và có sẵn các tệp âm thanh. Để dựng lại, bạn chỉ cần chạy các lệnh sau trong `intro-video` với Node.js 22.13 trở lên thuộc dòng 22 và npm.

```sh
npm ci
npm run dev
```

Chọn `StoryAudiobook` (tiếng Việt) hoặc `StoryAudiobookEN` (tiếng Anh) trong Remotion Studio để xem trước. Để kiểm tra và xuất bản dựng, mở cửa sổ dòng lệnh thứ hai trong cùng thư mục.

```sh
npm run lint
npm run render
npm run render:en
```

| Ngôn ngữ | Video H.264 và âm thanh AAC | Phụ đề rời |
|---|---|---|
| Tiếng Việt | `out/StoryAudiobook.mp4` | `out/StoryAudiobook.vi.srt` |
| Tiếng Anh | `out/StoryAudiobook.en.mp4` | `out/StoryAudiobook.en.srt` |

## Chỉnh sửa

`src/Composition.tsx` đặt thời điểm bắt đầu và kết thúc của từng cảnh, lời đọc, nhạc và chuyển cảnh. `src/Root.tsx` đặt thời lượng cả phim. `src/Scenes.tsx` chứa chữ, hình bìa và các cảnh minh họa. `src/Coast.tsx` vẽ hải đăng, mặt biển và tia sáng theo từng khung hình. Các chi tiết đồ họa này được điều khiển trong mã. `src/peaks.json` và `src/peaks-en.json` lưu biên độ của hai câu mở đầu, mỗi câu chia thành 62 đoạn.

Phụ đề trong `vi.json` và `en.json` dùng đơn vị mili giây và được xuất bằng `@remotion/captions`. Nếu thay lời hoặc đổi nhịp dựng, hãy sửa phụ đề tương ứng. Chạy `node subtitles.mjs vi` hoặc `node subtitles.mjs en` để xuất riêng phụ đề.

## Tư liệu

- Ảnh Studio lấy từ `docs/images`. Biểu tượng, bìa *Trạm đèn ven biển* và phông Playfair lấy từ `docs/landing`. Phông Nunito lấy từ tài nguyên web của StoryAudiobook. Giấy phép phông chữ nằm trong `public`.
- Bản tiếng Anh dùng hai giọng tạo bằng OmniVoice. Mẫu [The Letter in the Bottle](../docs/landing/the-letter.mp3) trên [trang tiếng Anh](../docs/index.html?lang=en) dùng cùng lời kể và câu thoại mở đầu. Ảnh Studio chụp từ thư viện minh họa với nguyên tác tiếng Anh và bản dịch tiếng Pháp.
- Trong bản tiếng Việt, cảnh mở đầu là đoạn viết thêm dựa trên *Lá thư trong chai*. Giọng người kể được tổng hợp bằng VieNeu, giọng người viết thư được tạo bằng chế độ thiết kế giọng của OmniVoice. Nhạc nền và tiếng biển được tổng hợp cho video này.
- Video minh họa quy trình bằng ảnh giao diện và đồ họa chuyển động. Khi tạo sách, người dùng cần cấu hình kết nối AI và bộ giọng phù hợp. Xem [hướng dẫn StoryAudiobook](../README.md) để biết yêu cầu cài đặt và điều khoản của các thành phần liên quan.
