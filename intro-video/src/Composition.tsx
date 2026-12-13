import { Audio } from "@remotion/media";
import { loadFont } from "@remotion/fonts";
import {
  AbsoluteFill,
  CanvasImage,
  Easing,
  Sequence,
  Track,
  interpolate,
  staticFile,
  useCurrentFrame,
} from "remotion";
import {
  Brand,
  Casting,
  Closing,
  Editions,
  ExportBook,
  ImportBook,
  Opening,
  Review,
} from "./Scenes";

void loadFont({
  family: "Nunito",
  url: staticFile("nunito-wght-normal.woff2"),
  weight: "200 1000",
});
void loadFont({ family: "Playfair", url: staticFile("playfair-regular.ttf") });
void loadFont({
  family: "PlayfairItalic",
  url: staticFile("playfair-italic.ttf"),
});

const Page = () => {
  const f = useCurrentFrame();
  const x = interpolate(f, [0, 20], [-2600, 2130], {
    easing: Easing.bezier(0.5, 0.1, 0.5, 0.9),
  });
  return (
    <AbsoluteFill
      style={{
        translate: `${x}px 0`,
        width: 2500,
        transform: "skewX(-13deg)",
        background:
          "linear-gradient(90deg,#7858e6 0% 3%,#291d42 3% 10%,#ffe4b3 10% 100%)",
      }}
    />
  );
};

export const Film = ({ english }: { english: boolean }) => {
  const voice = (name: string) =>
    staticFile(english ? `en/${name}.wav` : `${name}.wav`);
  return (
    <AbsoluteFill style={{ fontFamily: "Nunito", backgroundColor: "#241a3a" }}>
      <Track name="Hình ảnh">
        <Sequence name="Lá thư trong chai" durationInFrames={188}>
          <Opening english={english} />
        </Sequence>
        <Sequence name="StoryAudiobook" from={188} durationInFrames={150}>
          <Brand english={english} />
        </Sequence>
        <Sequence name="Mở sách" from={338} durationInFrames={112}>
          <ImportBook english={english} />
        </Sequence>
        <Sequence name="Chọn giọng" from={450} durationInFrames={131}>
          <Casting english={english} />
        </Sequence>
        <Sequence name="Bản ngôn ngữ" from={581} durationInFrames={150}>
          <Editions english={english} />
        </Sequence>
        <Sequence name="Duyệt từng câu" from={731} durationInFrames={113}>
          <Review english={english} />
        </Sequence>
        <Sequence name="Định dạng xuất" from={844} durationInFrames={131}>
          <ExportBook english={english} />
        </Sequence>
        <Sequence name="Tải StoryAudiobook" from={975} durationInFrames={150}>
          <Closing english={english} />
        </Sequence>
      </Track>
      <Track name="Lật trang">
        <Sequence name="Từ truyện sang sách" from={178} durationInFrames={21}>
          <Page />
        </Sequence>
        <Sequence
          name="Từ sách sang giọng đọc"
          from={440}
          durationInFrames={21}
        >
          <Page />
        </Sequence>
        <Sequence name="Trở lại trạm đèn" from={965} durationInFrames={21}>
          <Page />
        </Sequence>
      </Track>
      <CanvasImage
        name="Vân giấy"
        src={staticFile("paper.png")}
        style={{
          position: "absolute",
          inset: 0,
          width: 1920,
          height: 1080,
          mixBlendMode: "multiply",
          opacity: 0.085,
          pointerEvents: "none",
        }}
      />
      <Track name="Lời đọc">
        <Audio
          name="Người kể chuyện"
          src={voice("scene")}
          from={11}
          durationInFrames={86}
        />
        <Audio
          name="Người viết thư"
          src={voice("letter")}
          from={101}
          durationInFrames={67}
          volume={english ? 1 : 0.86}
        />
        <Audio
          name="Giới thiệu"
          src={voice("brand")}
          from={198}
          durationInFrames={134}
        />
        <Audio
          name="Nhập sách"
          src={voice("book")}
          from={346}
          durationInFrames={94}
        />
        <Audio
          name="Phân vai"
          src={voice("cast")}
          from={464}
          durationInFrames={96}
        />
        <Audio
          name="Ngôn ngữ"
          src={voice("language")}
          from={592}
          durationInFrames={129}
        />
        <Audio
          name="Nghe thử"
          src={voice("check")}
          from={738}
          durationInFrames={99}
        />
        <Audio
          name="Tải sách"
          src={voice("export")}
          from={860}
          durationInFrames={91}
        />
        <Audio
          name="Câu kết"
          src={voice("end")}
          from={1006}
          durationInFrames={58}
        />
      </Track>
      <Audio
        name="Nhạc nền · Thủy triều"
        src={staticFile("tide.mp3")}
        volume={0.75}
      />
    </AbsoluteFill>
  );
};
