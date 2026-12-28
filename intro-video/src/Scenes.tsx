import {
  AbsoluteFill,
  CanvasImage,
  Easing,
  Interactive,
  Sequence,
  interpolate,
  staticFile,
  useCurrentFrame,
} from "remotion";
import { Coast } from "./Coast";
import peaks from "./peaks.json";
import englishPeaks from "./peaks-en.json";
type Edition = { english: boolean };

const violet = "#6240ce";
const gold = "#ffe5ac";
const ink = "#271d40";
const paper = "#faf5e9";
const ease = (frame: number, start: number, end: number) =>
  interpolate(frame, [start, end], [0, 1], {
    easing: Easing.bezier(0.2, 0.8, 0.28, 1),
    extrapolateLeft: "clamp",
    extrapolateRight: "clamp",
  });

const Rise = ({
  children,
  delay = 0,
}: {
  children: React.ReactNode;
  delay?: number;
}) => {
  const f = useCurrentFrame();
  return (
    <div
      style={{
        opacity: ease(f, delay, delay + 14),
        translate: `0 ${46 * (1 - ease(f, delay, delay + 26))}px`,
      }}
    >
      {children}
    </div>
  );
};
const Signature = ({ dark = false }: { dark?: boolean }) => (
  <div
    style={{
      display: "flex",
      alignItems: "center",
      gap: 18,
      color: dark ? paper : ink,
      fontSize: 36,
      fontWeight: 950,
      letterSpacing: -1.6,
    }}
  >
    <CanvasImage
      name="Logo"
      src={staticFile("icon.png")}
      style={{
        width: 64,
        height: 64,
        filter: dark ? "brightness(0) invert(1)" : undefined,
      }}
    />
    Noveloud
  </div>
);

const Wave = ({
  english,
  voice,
  progress,
  color,
  width = 738,
}: {
  english: boolean;
  voice: keyof typeof peaks;
  progress: number;
  color: string;
  width?: number;
}) => (
  <svg
    width={width}
    height={104}
    viewBox="0 0 744 104"
    preserveAspectRatio="none"
  >
    {(english ? englishPeaks : peaks)[voice].map((peak, i) => {
      const height = 6 + peak * 96;
      return (
        <rect
          key={i}
          x={i * 12}
          y={52 - height / 2}
          width="7"
          height={height}
          rx="3.5"
          fill={color}
          opacity={i / 62 < progress ? 1 : 0.24}
        />
      );
    })}
  </svg>
);

export const Opening = ({ english }: Edition) => {
  const f = useCurrentFrame();
  return (
    <AbsoluteFill>
      <Coast />
      <div style={{ position: "absolute", left: 132, top: 84 }}>
        <Signature dark />
      </div>
      <div
        style={{
          position: "absolute",
          left: 132,
          top: 257,
          width: 990,
          color: paper,
          fontFamily: "Playfair",
          lineHeight: 1.28,
          letterSpacing: -1.6,
        }}
      >
        <div
          style={{
            opacity: 1 - ease(f, 88, 100),
            translate: `0 ${-30 * ease(f, 88, 100)}px`,
          }}
        >
          <Rise>
            <Interactive.Div name="Mở truyện" style={{ fontSize: 78 }}>
              {english
                ? "Nora unfolded the letter."
                : "Linh mở lá thư trong chai."}
            </Interactive.Div>
          </Rise>
          <Rise delay={39}>
            <Interactive.Div
              name="Lời dẫn"
              style={{
                fontSize: 78,
                fontFamily: "PlayfairItalic",
                color: "#ffe5ac",
              }}
            >
              {english ? "Just one line." : "Chỉ có một dòng chữ."}
            </Interactive.Div>
          </Rise>
        </div>
        <div
          style={{
            position: "absolute",
            top: -20,
            opacity: ease(f, 98, 111),
            translate: `0 ${25 * (1 - ease(f, 98, 114))}px`,
          }}
        >
          <Interactive.Div
            name="Lời trong thư"
            style={{
              fontSize: 88,
              fontFamily: "PlayfairItalic",
              color: "#ffe5ac",
              lineHeight: 1.2,
              whiteSpace: "pre-line",
            }}
          >
            {english
              ? "“Light the beacon\ntonight.”"
              : "“Đêm nay, hãy thắp lại\nngọn đèn.”"}
          </Interactive.Div>
        </div>
        <div
          style={{
            position: "absolute",
            top: 290,
            opacity: 1 - ease(f, 89, 98) + ease(f, 99, 110),
          }}
        >
          <Wave
            english={english}
            voice={f < 98 ? "scene" : "letter"}
            progress={f < 98 ? (f - 11) / 85 : (f - 101) / 66}
            color={f < 98 ? "#cbbaff" : gold}
          />
        </div>
      </div>
    </AbsoluteFill>
  );
};

const Cover = ({ english }: Edition) => (
  <div
    style={{
      width: 560,
      height: 692,
      position: "relative",
      boxShadow: "0 46px 70px -20px #24143d66, 0 16px 19px -10px #27153255",
      borderRadius: 10,
    }}
  >
    <div
      style={{
        position: "absolute",
        inset: "14px -19px -15px 14px",
        background:
          "repeating-linear-gradient(0deg,#eedcb7 0px 2px,#ccba94 2px 3px)",
        border: "5px solid #382852",
        borderRadius: 11,
      }}
    />
    <div
      style={{
        position: "absolute",
        inset: 0,
        borderRadius: "6px 14px 14px 6px",
        overflow: "hidden",
        background: ink,
      }}
    >
      <CanvasImage
        name="Bìa minh họa"
        src={staticFile("tram-den.webp")}
        style={{ width: 560, height: 692 }}
      />
      <div
        style={{
          position: "absolute",
          inset: 0,
          background:
            "linear-gradient(90deg,#0006,transparent 1.5%,#fff2 3%,#0006 5%,#fff1 6%,transparent 10%)",
        }}
      />
      <div
        style={{
          position: "absolute",
          top: 53,
          left: 25,
          right: 0,
          textAlign: "center",
          fontSize: english ? 74 : 78,
          color: gold,
          lineHeight: 1.08,
          fontFamily: "Playfair",
        }}
      >
        <Interactive.Div name="Tên sách">
          {english ? "The Coastal" : "Trạm đèn"}
        </Interactive.Div>
        <Interactive.Div
          name="Tên sách dòng hai"
          style={{ fontFamily: "PlayfairItalic" }}
        >
          {english ? "Lighthouse" : "ven biển"}
        </Interactive.Div>
      </div>
    </div>
  </div>
);

export const Brand = ({ english }: Edition) => {
  const f = useCurrentFrame();
  return (
    <AbsoluteFill style={{ background: paper }}>
      <svg width={1920} height={1080} style={{ position: "absolute" }}>
        {Array.from({ length: 29 }, (_, i) => (
          <path
            key={i}
            d={`M-20 ${835 + i * 9} C610 ${670 + i * 9},870 ${1090 - i * 5},1330 ${574 + i * 12} S1830 ${260 + i * 14},1990 ${285 + i * 14}`}
            fill="none"
            stroke="#9474cc"
            opacity=".36"
            strokeWidth="1.6"
            strokeDasharray="1060 46 65 12"
            strokeDashoffset={-f * 2}
          />
        ))}
      </svg>
      <div style={{ position: "absolute", left: 130, top: 281, color: ink }}>
        <Rise>
          <CanvasImage
            name="Biểu tượng Noveloud"
            src={staticFile("icon.png")}
            style={{ width: 126, height: 126 }}
          />
        </Rise>
        <Rise delay={4}>
          <Interactive.Div
            name="Thương hiệu"
            style={{
              fontWeight: 1000,
              letterSpacing: -8,
              fontSize: 129,
              marginTop: 30,
            }}
          >
            Noveloud
          </Interactive.Div>
        </Rise>
        <Rise delay={15}>
          <Interactive.Div
            name="Giới thiệu"
            style={{
              fontSize: 71,
              fontFamily: "PlayfairItalic",
              color: "#6240ce",
            }}
          >
            {english ? "From page to voice." : "Từ trang sách đến giọng đọc."}
          </Interactive.Div>
        </Rise>
      </div>
      <div
        style={{
          position: "absolute",
          right: 173,
          top: 173,
          rotate: `${11 - 5 * ease(f, 0, 50) - f * 0.01}deg`,
          translate: `${(1 - ease(f, 0, 35)) * 300}px ${-f * 0.14 + 24}px`,
          scale: 0.94 + f * 0.0005,
        }}
      >
        <Cover english={english} />
      </div>
    </AbsoluteFill>
  );
};

export const ImportBook = ({ english }: Edition) => {
  const f = useCurrentFrame();
  const zoom = ease(f, 33, 80);
  return (
    <AbsoluteFill style={{ background: paper }}>
      <div style={{ position: "absolute", left: 130, top: 79 }}>
        <Signature />
      </div>
      <div style={{ position: "absolute", left: 130, top: 331, color: ink }}>
        <Rise>
          <Interactive.Div
            name="Nhập tệp"
            style={{ fontSize: 83, fontFamily: "Playfair" }}
          >
            {english ? "Choose your" : "Chọn chương"}
          </Interactive.Div>
        </Rise>
        <Rise delay={4}>
          <Interactive.Div
            name="Chọn chương"
            style={{
              fontSize: 95,
              fontFamily: "PlayfairItalic",
              color: "#6240ce",
              lineHeight: 1.24,
            }}
          >
            {english ? "chapters" : "bạn muốn nghe"}
          </Interactive.Div>
        </Rise>
        <Rise delay={10}>
          <Interactive.Div
            name="Định dạng"
            style={{ fontSize: 43, fontWeight: 800, marginTop: 42 }}
          >
            {english
              ? "EPUB or text-based PDF"
              : "EPUB hoặc PDF có lớp văn bản"}
          </Interactive.Div>
        </Rise>
      </div>
      <div
        style={{
          position: "absolute",
          left: 951,
          top: 147,
          width: 1536,
          height: 960,
          borderRadius: 24,
          overflow: "hidden",
          boxShadow: "0 24px 66px #36266833",
          transformOrigin: "top left",
          scale: 1.05 + 0.94 * zoom,
          translate: `${(1 - ease(f, 0, 26)) * 380}px 0`,
        }}
      >
        <CanvasImage
          name="Studio · Thư viện chương"
          src={staticFile(
            english ? "en/studio-reading-en.webp" : "studio-doc-va-nghe.webp",
          )}
          style={{ width: 1536, height: 960 }}
        />
        <div
          style={{
            position: "absolute",
            left: 0,
            top: 0,
            width: 74,
            height: 76,
            background: "#1d1836",
            color: "#fff",
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            gap: 4,
            paddingTop: 9,
            boxSizing: "border-box",
            fontSize: 11,
            fontWeight: 850,
          }}
        >
          <CanvasImage
            name="Logo Noveloud trong Studio"
            src={staticFile("icon.png")}
            style={{ width: 30, height: 30, filter: "brightness(0) invert(1)" }}
          />
          Noveloud
        </div>
        <div
          style={{
            position: "absolute",
            left: 81,
            top: 96,
            width: 244,
            height: 69,
            border: `3px solid ${violet}`,
            background: "#7046ee13",
            borderRadius: 12,
            opacity: ease(f, 61, 75),
          }}
        />
      </div>
    </AbsoluteFill>
  );
};

export const Casting = ({ english }: Edition) => {
  const f = useCurrentFrame();
  return (
    <AbsoluteFill
      style={{ background: ink, color: paper, alignItems: "center" }}
    >
      <div style={{ marginTop: 124 }}>
        <Rise>
          <Interactive.Div
            name="Phân vai"
            style={{ fontFamily: "Playfair", fontSize: 99, letterSpacing: -2 }}
          >
            {english ? "A voice for every character" : "Mỗi vai một giọng đọc"}
          </Interactive.Div>
        </Rise>
      </div>
      <div style={{ width: 1550, marginTop: 97 }}>
        <Rise delay={4}>
          <div
            style={{
              height: 232,
              borderTop: "2px solid #fef1de55",
              display: "flex",
              alignItems: "center",
            }}
          >
            <div style={{ width: 806 }}>
              <Interactive.Div
                name="Vai kể"
                style={{ color: "#cbbaff", fontSize: 36, fontWeight: 850 }}
              >
                {english ? "Narrator" : "Người kể chuyện"}
              </Interactive.Div>
              <Interactive.Div
                name="Câu kể"
                style={{ fontFamily: "Playfair", fontSize: 52, marginTop: 12 }}
              >
                {english
                  ? "Nora unfolded the letter."
                  : "Linh mở lá thư trong chai."}
              </Interactive.Div>
            </div>
            <Wave
              english={english}
              voice="scene"
              progress={ease(f, 10, 72)}
              color="#cbbaff"
            />
          </div>
        </Rise>
        <Rise delay={42}>
          <div
            style={{
              height: 232,
              borderTop: "2px solid #fef1de55",
              borderBottom: "2px solid #fef1de55",
              display: "flex",
              alignItems: "center",
            }}
          >
            <div style={{ width: 806 }}>
              <Interactive.Div
                name="Vai trong thư"
                style={{ color: "#ffe5ac", fontSize: 36, fontWeight: 850 }}
              >
                {english ? "Letter writer" : "Người viết thư"}
              </Interactive.Div>
              <Interactive.Div
                name="Câu thoại"
                style={{
                  fontFamily: "PlayfairItalic",
                  fontSize: 49,
                  marginTop: 12,
                }}
              >
                {english
                  ? "“Light the beacon tonight.”"
                  : "“Đêm nay, hãy thắp lại ngọn đèn.”"}
              </Interactive.Div>
            </div>
            <Wave
              english={english}
              voice="letter"
              progress={ease(f, 55, 115)}
              color={gold}
            />
          </div>
        </Rise>
      </div>
      <div style={{ position: "absolute", bottom: 70 }}>
        <Signature dark />
      </div>
    </AbsoluteFill>
  );
};

export const Editions = ({ english }: Edition) => {
  const f = useCurrentFrame();
  const languages = english
    ? [
        "Vietnamese",
        "English",
        "Mandarin",
        "Japanese",
        "Korean",
        "French",
        "German",
        "Spanish",
        "Italian",
        "Portuguese",
        "Russian",
        "Hindi",
        "Thai",
        "Indonesian",
      ]
    : [
        "Tiếng Việt",
        "Tiếng Anh",
        "Tiếng Trung",
        "Tiếng Nhật",
        "Tiếng Hàn",
        "Tiếng Pháp",
        "Tiếng Đức",
        "Tiếng Tây Ban Nha",
        "Tiếng Ý",
        "Tiếng Bồ Đào Nha",
        "Tiếng Nga",
        "Tiếng Hindi",
        "Tiếng Thái",
        "Tiếng Indonesia",
      ];
  return (
    <AbsoluteFill style={{ background: paper, color: ink }}>
      <div style={{ position: "absolute", top: 80, left: 130 }}>
        <Signature />
      </div>
      <div style={{ position: "absolute", top: 173, left: 154 }}>
        <Rise>
          <Interactive.Div
            name="Số ngôn ngữ"
            style={{
              fontSize: 355,
              lineHeight: 1.1,
              letterSpacing: -29,
              color: "#6240ce",
              fontWeight: 950,
            }}
          >
            14
          </Interactive.Div>
        </Rise>
        <Rise delay={7}>
          <Interactive.Div
            name="Ngôn ngữ"
            style={{ fontFamily: "Playfair", fontSize: 102 }}
          >
            {english ? "languages" : "ngôn ngữ"}
          </Interactive.Div>
        </Rise>
        <Rise delay={15}>
          <Interactive.Div
            name="Lựa chọn"
            style={{ marginTop: 34, fontSize: 45, fontWeight: 750 }}
          >
            {english
              ? "Original or translated."
              : "Nghe bản gốc hoặc bản dịch."}
          </Interactive.Div>
        </Rise>
      </div>
      <div
        style={{
          position: "absolute",
          left: 915,
          top: 0,
          width: 1005,
          height: 1080,
          background: "#e9e0fb",
        }}
      >
        {languages.map((name, i) => {
          const step = ease(f, 0, 134);
          const y = (i - (english ? 1 + 4 * step : 5.3 - 4.3 * step)) * 148;
          const focus = Math.max(0, 1 - Math.abs(y) / 148);
          return (
            <div
              key={name}
              style={{
                position: "absolute",
                left: 116,
                top: 476 + y,
                color: violet,
                opacity: 0.25 + 0.75 * focus,
                fontSize: 72 + 17 * focus,
                letterSpacing: -3,
                fontWeight: 920,
                whiteSpace: "nowrap",
              }}
            >
              {name}
            </div>
          );
        })}
        <div
          style={{
            position: "absolute",
            inset: 0,
            background:
              "linear-gradient(#e9e0fb,transparent 35%,transparent 65%,#e9e0fb)",
          }}
        />
        <div
          style={{
            position: "absolute",
            top: 465,
            left: 48,
            width: 899,
            height: 145,
            borderBlock: "2px solid #6240ce78",
          }}
        />
      </div>
    </AbsoluteFill>
  );
};

export const Review = ({ english }: Edition) => {
  const f = useCurrentFrame();
  const zoom = ease(f, 32, 82);
  return (
    <AbsoluteFill
      style={{ background: paper, color: ink, alignItems: "center" }}
    >
      <div style={{ marginTop: 110 }}>
        <Rise>
          <Interactive.Div
            name="Duyệt lời"
            style={{ fontFamily: "Playfair", fontSize: 92, letterSpacing: -2 }}
          >
            {english
              ? "Compare, edit and listen"
              : "Đối chiếu và nghe thử từng câu"}
          </Interactive.Div>
        </Rise>
      </div>
      <div
        style={{
          position: "absolute",
          top: 335,
          width: 1610,
          height: 619,
          background: "white",
          boxShadow: "0 20px 56px #32205025",
          borderRadius: 24,
          overflow: "hidden",
          translate: `0 ${(1 - ease(f, 0, 22)) * 120}px`,
        }}
      >
        <div
          style={{
            position: "absolute",
            left: 0,
            top: 0,
            transformOrigin: "top left",
            scale: 1.78 + zoom * 2.07,
            translate: `${-1720 * zoom}px ${-465 - 878 * zoom}px`,
          }}
        >
          <CanvasImage
            name="Studio · Đối chiếu bản dịch"
            src={staticFile(
              english
                ? "en/studio-translation-en.webp"
                : "doi-chieu-ban-dich.webp",
            )}
            style={{ width: 905, height: english ? 915 : 802 }}
          />
          <div
            style={{
              position: "absolute",
              left: 468,
              top: 450,
              width: english ? 72 : 69,
              height: 30,
              background: "#ffe37944",
              border: "2px solid #dc9c22",
              opacity: ease(f, 43, 54) * (1 - ease(f, 73, 83)),
              borderRadius: 6,
            }}
          />
          <div
            style={{
              position: "absolute",
              left: english ? 542 : 540,
              top: 450,
              width: english ? 94 : 100,
              height: 30,
              background: "#7643ea20",
              border: "2px solid #7243d9",
              opacity: ease(f, 71, 83),
              borderRadius: 6,
            }}
          />
        </div>
      </div>
    </AbsoluteFill>
  );
};

export const ExportBook = ({ english }: Edition) => {
  const f = useCurrentFrame();
  return (
    <AbsoluteFill style={{ background: "#ebe3fc", color: ink }}>
      <div
        style={{
          position: "absolute",
          top: 183,
          left: 224,
          rotate: `${-6 + f * 0.015}deg`,
          translate: `${-240 * (1 - ease(f, 0, 30))}px 0`,
        }}
      >
        <Cover english={english} />
      </div>
      <div style={{ position: "absolute", top: 183, left: 966 }}>
        <Rise>
          <Interactive.Div
            name="Xuất file"
            style={{ fontSize: english ? 72 : 83, fontFamily: "Playfair" }}
          >
            {english ? "Save your audiobook" : "Lưu sách nói"}
          </Interactive.Div>
        </Rise>
        <Rise delay={7}>
          <Interactive.Div
            name="MP3"
            style={{
              marginTop: 54,
              fontWeight: 1000,
              color: "#6240ce",
              fontSize: 102,
              letterSpacing: -5,
              lineHeight: 1.14,
            }}
          >
            MP3
          </Interactive.Div>
          <Interactive.Div
            name="Chương"
            style={{ fontSize: 44, fontWeight: 750 }}
          >
            {english ? "By chapter or as one file" : "Từng chương hoặc cả cuốn"}
          </Interactive.Div>
        </Rise>
        <Rise delay={42}>
          <Interactive.Div
            name="M4B"
            style={{
              marginTop: 58,
              fontWeight: 1000,
              color: "#6240ce",
              fontSize: 102,
              letterSpacing: -5,
              lineHeight: 1.14,
            }}
          >
            M4B
          </Interactive.Div>
          <Interactive.Div
            name="Mục lục"
            style={{ fontSize: 44, fontWeight: 750 }}
          >
            {english
              ? "One file with a chapter menu"
              : "Một tệp có mục lục theo chương"}
          </Interactive.Div>
        </Rise>
      </div>
    </AbsoluteFill>
  );
};

export const Closing = ({ english }: Edition) => (
  <AbsoluteFill>
    <Coast final />
    <div style={{ position: "absolute", left: 128, top: 179, color: paper }}>
      <Rise>
        <CanvasImage
          name="Dấu hiệu âm thanh"
          src={staticFile("icon.png")}
          style={{ width: 122, height: 122, filter: "brightness(0) invert(1)" }}
        />
      </Rise>
      <Rise delay={3}>
        <Interactive.Div
          name="Noveloud"
          style={{
            fontWeight: 1000,
            fontSize: 127,
            letterSpacing: -8,
            marginTop: 12,
          }}
        >
          Noveloud
        </Interactive.Div>
      </Rise>
      <Rise delay={9}>
        <Interactive.Div
          name="Câu kết"
          style={{
            fontFamily: "PlayfairItalic",
            fontSize: 58,
            color: "#ffe5ac",
          }}
        >
          {english
            ? "Which book will you hear first?"
            : "Bạn muốn nghe cuốn sách nào đầu tiên?"}
        </Interactive.Div>
      </Rise>
      <Rise delay={18}>
        <Interactive.Div
          name="Địa chỉ dự án"
          style={{ marginTop: 50, fontSize: 38, fontWeight: 800 }}
        >
          github.com/genrang123/Noveloud
        </Interactive.Div>
      </Rise>
    </div>
    <Sequence from={25} layout="none">
      <div
        style={{
          position: "absolute",
          left: 130,
          bottom: 80,
          color: paper,
          fontSize: 28,
          textShadow: "0 1px 6px #201733",
          fontWeight: 780,
          background: ink,
          padding: "8px 17px",
          borderRadius: 10,
        }}
      >
        {english
          ? "AI voices created with OmniVoice"
          : "Giọng đọc tổng hợp bằng VieNeu và OmniVoice"}
      </div>
    </Sequence>
  </AbsoluteFill>
);
