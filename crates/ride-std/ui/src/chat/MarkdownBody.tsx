import { useEffect, useMemo, useRef, useState } from 'react';
import { Streamdown } from 'streamdown';
import type { CodeHighlighterPlugin } from '@streamdown/code';
import type { DiagramPlugin } from '@streamdown/mermaid';
import type { MathPlugin } from '@streamdown/math';
import { peekMediaAssetUrl, resolveMediaAssetUrl } from '@ride/sdk';

let cachedCodePlugin: CodeHighlighterPlugin | null = null;
let codePluginPromise: Promise<CodeHighlighterPlugin> | null = null;

function loadCodePlugin(): Promise<CodeHighlighterPlugin> {
  if (cachedCodePlugin) return Promise.resolve(cachedCodePlugin);
  if (!codePluginPromise) {
    codePluginPromise = import('@streamdown/code').then((mod) => {
      cachedCodePlugin = mod.createCodePlugin({ themes: ['github-light', 'github-dark'] });
      return cachedCodePlugin;
    });
  }
  return codePluginPromise;
}

export function useRafThrottledValue(value: string, active: boolean): string {
  const [throttled, setThrottled] = useState(value);
  const latestRef = useRef(value);
  const rafRef = useRef<number | null>(null);
  latestRef.current = value;

  useEffect(() => {
    if (!active) {
      if (rafRef.current !== null) {
        cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      setThrottled(value);
      return;
    }
    if (rafRef.current === null) {
      rafRef.current = requestAnimationFrame(() => {
        rafRef.current = null;
        setThrottled(latestRef.current);
      });
    }
  }, [value, active]);

  useEffect(() => {
    return () => {
      if (rafRef.current !== null) {
        cancelAnimationFrame(rafRef.current);
      }
    };
  }, []);

  return active ? throttled : value;
}

export interface MarkdownBodyProps {
  text: string;
  streaming?: boolean;
  agentId?: string | null;
  muted?: boolean;
  onPreviewImage?: (src: string, alt?: string) => void;
}

export function MarkdownBody({
  text,
  streaming = false,
  agentId = null,
  muted = false,
  onPreviewImage,
}: MarkdownBodyProps) {
  const displayText = useRafThrottledValue(text, streaming);
  const [codePlugin, setCodePlugin] = useState<CodeHighlighterPlugin | null>(() => cachedCodePlugin);
  const [mermaidPlugin, setMermaidPlugin] = useState<DiagramPlugin | null>(null);
  const [mathPlugin, setMathPlugin] = useState<MathPlugin | null>(null);

  const needsCode = useMemo(() => /```/.test(displayText), [displayText]);
  const needsMermaid = useMemo(() => /```\s*mermaid/i.test(displayText), [displayText]);
  const needsMath = useMemo(
    () => /\$\$[\s\S]*?\$\$|\$[^$\n]+\$/.test(displayText),
    [displayText],
  );

  useEffect(() => {
    if (!needsCode || codePlugin) return;
    let alive = true;
    void loadCodePlugin().then((plugin) => {
      if (alive) setCodePlugin(plugin);
    });
    return () => {
      alive = false;
    };
  }, [needsCode, codePlugin]);

  useEffect(() => {
    if (!needsMermaid || mermaidPlugin) return;
    let alive = true;
    void import('@streamdown/mermaid').then((mod) => {
      if (alive) setMermaidPlugin(mod.mermaid);
    });
    return () => {
      alive = false;
    };
  }, [needsMermaid, mermaidPlugin]);

  useEffect(() => {
    if (!needsMath || mathPlugin) return;
    let alive = true;
    void import('@streamdown/math').then((mod) => {
      if (alive) setMathPlugin(mod.math);
    });
    return () => {
      alive = false;
    };
  }, [needsMath, mathPlugin]);

  const plugins = useMemo(() => {
    const map: { code?: CodeHighlighterPlugin; mermaid?: DiagramPlugin; math?: MathPlugin } = {};
    if (codePlugin) map.code = codePlugin;
    if (mermaidPlugin) map.mermaid = mermaidPlugin;
    if (mathPlugin) map.math = mathPlugin;
    return map;
  }, [codePlugin, mermaidPlugin, mathPlugin]);

  const [mediaRev, setMediaRev] = useState(0);
  useEffect(() => {
    if (!agentId) return;
    const matches = text.match(/asset:[^\s)"'>]+/g);
    if (!matches) return;
    let cancelled = false;
    const unresolved = [...new Set(matches)].filter((u) => !peekMediaAssetUrl(agentId, u));
    if (unresolved.length === 0) return;
    void Promise.all(unresolved.map((u) => resolveMediaAssetUrl(agentId, u))).then(() => {
      if (!cancelled) setMediaRev((r) => r + 1);
    });
    return () => {
      cancelled = true;
    };
  }, [agentId, text]);

  const urlTransform = useMemo(
    () => (url: string) => {
      void mediaRev;
      if (url.startsWith('asset:') && agentId) {
        return peekMediaAssetUrl(agentId, url);
      }
      return url;
    },
    [agentId, mediaRev],
  );

  return (
    <div
      className={muted ? 'ride-markdown-prose ride-markdown-muted' : 'ride-markdown-prose'}
      onClick={(e) => {
        if (!onPreviewImage) return;
        const target = e.target as HTMLElement | null;
        if (target && target.tagName === 'IMG') {
          const img = target as HTMLImageElement;
          onPreviewImage(img.src, img.alt);
        }
      }}
      style={{
        userSelect: 'text',
        wordBreak: 'break-word',
      }}
    >
      <Streamdown
        mode={streaming ? 'streaming' : 'static'}
        isAnimating={streaming}
        shikiTheme={['github-light', 'github-dark']}
        plugins={plugins}
        urlTransform={urlTransform}
        controls={{ code: true, table: false, mermaid: true }}
        lineNumbers={false}
      >
        {displayText}
      </Streamdown>
    </div>
  );
}
