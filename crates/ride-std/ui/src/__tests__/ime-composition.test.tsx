import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { TooltipProvider } from '@ride/ui';
import { Composer } from '../chat/Composer';

function renderComposer(onSend: () => Promise<void>) {
  return render(
    <TooltipProvider>
      <Composer
        agentId="agent-1"
        value="hello"
        onChange={() => {}}
        attachments={[]}
        onAttachFiles={async () => {}}
        onRemoveAttachment={() => {}}
        onSend={onSend}
        onInterrupt={async () => {}}
        onWithdraw={async () => {}}
        onRunSlash={async () => {}}
        busy={false}
        models={[{ name: 'test/model', provider: 'test', input: ['text'], effort: [] }]}
        selectedModel="test/model"
        selectedEffort={null}
        onSelectModel={() => {}}
        commands={[]}
      />
    </TooltipProvider>,
  );
}

describe('Composer macOS WKWebView IME compatibility', () => {
  it('ignores Enter during active composition, WebKit keyCode=229, and post-compositionend trailing Enter', () => {
    const onSend = vi.fn().mockResolvedValue(undefined);
    renderComposer(onSend);
    const input = screen.getByTestId('composer-input');

    // 1. Standard W3C isComposing=true
    fireEvent.keyDown(input, { key: 'Enter', isComposing: true });
    expect(onSend).not.toHaveBeenCalled();

    // 2. macOS WKWebView / Safari quirk: compositionend fires first, then keydown Enter with keyCode=229 and isComposing=false
    fireEvent.keyDown(input, { key: 'Enter', keyCode: 229, isComposing: false });
    expect(onSend).not.toHaveBeenCalled();

    // 3. Third-party macOS IME quirk: compositionstart -> compositionend -> immediate keydown Enter with keyCode=13
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: 'Enter', keyCode: 13, isComposing: false });
    expect(onSend).not.toHaveBeenCalled();

    fireEvent.compositionEnd(input, { data: 'hello' });
    fireEvent.keyDown(input, { key: 'Enter', keyCode: 13, isComposing: false });
    expect(onSend).not.toHaveBeenCalled();

    // 4. Subsequent intentional Enter sends normally
    fireEvent.keyDown(input, { key: 'Enter', keyCode: 13, isComposing: false });
    expect(onSend).toHaveBeenCalledTimes(1);
  });
});
