import { useEffect, useRef, type CSSProperties } from 'react';
import {
  ArrowLeftRight,
  AudioLines,
  BookOpen,
  Laptop,
  MoveHorizontal,
  Pause,
  Pipette,
  ScanLine,
  Smartphone,
  StickyNote,
  Video,
  type LucideIcon,
} from 'lucide-react';
import './toolbox.css';

export const toolIcons: Record<string, LucideIcon> = {
  'screenshot-annotate': ScanLine,
  'sticky-notes': StickyNote,
  dictionary: BookOpen,
  'realtime-subtitle': AudioLines,
  'lightweight-recorder': Video,
  'color-picker': Pipette,
  'file-transfer': ArrowLeftRight,
};

function Waveform() {
  const ref = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    const subtitleCard = ref.current!.closest('button')!;
    // 共用时间轴，移出时缓慢减小振幅，快速折返时保留相位。
    const bars = subtitleCard.querySelectorAll<HTMLElement>('.wave i');
    const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
    let frame = 0,
      lastTime = 0,
      phase = 0,
      amount = 0,
      hovered = false;
    function animateWave(time: number) {
      const elapsed = Math.min(40, Math.max(0, time - lastTime));
      lastTime = time;
      phase += elapsed * 0.005;
      amount = Math.min(1, Math.max(0, amount + ((hovered ? 1 : -1) * elapsed) / 380));
      const strength = amount * amount * (3 - 2 * amount);
      bars.forEach((bar, i) => {
        const motion =
          0.31 * Math.sin(phase + i * 0.69) + 0.12 * Math.sin(phase * 1.6 - i * 0.43) - 0.27;
        bar.style.transform = amount ? 'scaleY(' + (1 + strength * motion) + ')' : '';
      });
      frame = hovered || amount ? requestAnimationFrame(animateWave) : 0;
    }
    function updateWave() {
      hovered = subtitleCard.matches(':hover') && !reducedMotion.matches;
      if (reducedMotion.matches) {
        cancelAnimationFrame(frame);
        frame = amount = 0;
        bars.forEach((bar) => (bar.style.transform = ''));
      } else if (hovered && !frame) {
        lastTime = performance.now();
        frame = requestAnimationFrame(animateWave);
      }
    }
    subtitleCard.addEventListener('pointerenter', updateWave);
    subtitleCard.addEventListener('pointerleave', updateWave);
    reducedMotion.addEventListener('change', updateWave);

    return () => {
      cancelAnimationFrame(frame);
      subtitleCard.removeEventListener('pointerenter', updateWave);
      subtitleCard.removeEventListener('pointerleave', updateWave);
      reducedMotion.removeEventListener('change', updateWave);
    };
  }, []);
  return (
    <span className="wave" ref={ref}>
      {Array.from({ length: 31 }, (_, i) => {
        const height =
          7 +
          Math.sin((i * Math.PI) / 30) *
            (35 + 31 * Math.cos((i - 15) * 0.64) + 17 * Math.cos(i * 2.08));
        return (
          <i
            key={i}
            style={
              { height: Math.max(7, height) + '%', '--mix': (100 * i) / 30 + '%' } as CSSProperties
            }
          />
        );
      })}
    </span>
  );
}

export function ToolArt({ id, elapsed }: { id: string; elapsed?: string }) {
  switch (id) {
    case 'screenshot-annotate':
      return (
        <svg className="land" viewBox="0 0 190 120">
          <defs>
            <linearGradient id="sky" x2="0" y2="1">
              <stop stopColor="#72bafd" />
              <stop offset="1" stopColor="#fff4d8" />
            </linearGradient>
            <clipPath id="crop">
              <rect x="28" y="19" width="134" height="82" rx="6" />
            </clipPath>
          </defs>
          <g clipPath="url(#crop)">
            <path fill="url(#sky)" d="M28 19h134v82H28z" />
            <circle fill="#fff6c1" cx="123" cy="41" r="10" />
            <path fill="#7cb2df" d="M27 67l30-19 41 22 43-14 23 10v40H27" />
            <path fill="#467fc5" d="M27 81l62-39 54 48 20-5v21H27" />
            <path fill="#fafafa" d="M65 57l24-15 17 15-12-5-1 6-7-7-8 7 1-5" />
            <path fill="#224b87" d="M27 71q40 27 88 6l49-17v46H27" />
          </g>
          <path
            className="corners"
            stroke="currentColor"
            strokeWidth="2.6"
            fill="none"
            strokeLinecap="round"
            d="M20 31V12h19m112 0h19v19M20 89v19h19m112 0h19V89"
          />
        </svg>
      );
    case 'dictionary':
      return (
        <svg className="dictionary" viewBox="0 0 120 120">
          <defs>
            <linearGradient id="cloth" x1="0" x2="1" y1="0" y2="1">
              <stop stopColor="var(--cover)" />
              <stop offset="1" stopColor="var(--shade)" />
            </linearGradient>
            <linearGradient id="spine">
              <stop stopColor="#104c48" />
              <stop offset=".45" stopColor="#278c7c" />
              <stop offset="1" stopColor="#125953" />
            </linearGradient>
          </defs>
          <rect x="18" y="12" width="84" height="101" rx="8" fill="#104e47" />
          <rect x="23" y="17" width="77" height="93" rx="6" fill="#fff5da" />
          <path d="M29 105H98M28 108H96" stroke="#cfbf9f" strokeWidth=".8" />
          <path d="M72 102h10v15l-5-4-5 4z" fill="#e79a46" />
          <rect x="90" y="23" width="15" height="17" rx="3" fill="#f3bf60" />
          <rect x="90" y="43" width="15" height="17" rx="3" fill="#8bd4c8" />
          <rect x="90" y="63" width="15" height="17" rx="3" fill="#ef936d" />
          <path
            d="M27 6h66a5 5 0 0 1 5 5v86a5 5 0 0 1-5 5H27q-9 0-9 7V15q0-9 9-9"
            fill="url(#cloth)"
          />
          <path fill="url(#spine)" d="M30 6v96h-3q-9 0-9 7V15q0-9 9-9z" />
          <path d="M21 21h7m-7 4h7m-7 60h7m-7 4h7" stroke="#f8d389" strokeWidth="1.5" />
          <path d="M41 28h45M41 77h45" stroke="#fae3a9" strokeWidth="1.4" />
          <text
            x="64"
            y="56"
            fill="#fff9e9"
            text-anchor="middle"
            fontFamily="Georgia,serif"
            fontSize="29"
            fontWeight="bold"
          >
            Aa
          </text>
          <text
            x="64"
            y="69"
            fill="#ffefc2"
            text-anchor="middle"
            fontFamily="Georgia,serif"
            fontSize="7.5"
            letterSpacing=".1"
          >
            DICTIONARY
          </text>
        </svg>
      );
    case 'sticky-notes':
      return (
        <>
          <span className="paper back" />
          <span className="paper">
            <b />
            <b />
            <b />
            <b />
          </span>
        </>
      );
    case 'realtime-subtitle':
      return <Waveform />;
    case 'lightweight-recorder':
      return (
        <span className="watch">
          {elapsed ?? '00:12:48'}
          <Pause size={15} />
        </span>
      );
    case 'color-picker':
      return (
        <>
          <span className="lens">
            {Array.from({ length: 49 }, (_, i) => (
              <b
                key={i}
                style={{
                  background:
                    i === 24
                      ? '#8464F6'
                      : 'hsl(' +
                        (178 + (i % 7) * 27) +
                        ' 80% ' +
                        (81 - Math.floor(i / 7) * 6) +
                        '%)',
                }}
              />
            ))}
          </span>
          <span className="chip">#8464F6</span>
        </>
      );
    case 'file-transfer':
      return (
        <span className="transfer">
          <Laptop size={92} strokeWidth={1.15} />
          <MoveHorizontal size={38} />
          <Smartphone size={62} strokeWidth={1.15} />
        </span>
      );
    default:
      return null;
  }
}
