import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  Button,
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogTitle,
  DialogTrigger,
  RideMotionProvider,
  TOAST_MOTION,
  ToastProvider,
  useToast,
} from '@ride/ui';

function createDeferredAnimation() {
  let resolveFinished!: () => void;
  const finished = new Promise<Animation>((resolve) => {
    resolveFinished = () => resolve({} as Animation);
  });
  const anim = {
    finished,
    playState: 'running',
    pending: false,
    effect: {
      getTiming: () => ({ duration: 140, iterations: 1 }),
    },
  } as unknown as Animation;
  return { anim, finish: resolveFinished };
}

function ControlledDialogHarness({ dismissible = true }: { dismissible?: boolean }) {
  const [open, setOpen] = useState(false);
  return (
    <div>
      <Button onClick={() => setOpen(true)}>Open Controlled</Button>
      <Dialog
        open={open}
        onOpenChange={setOpen}
        dismissible={dismissible}
        title="Controlled Title"
        description="Controlled Description"
        actions={<Button onClick={() => setOpen(false)}>Close Action</Button>}
      >
        <input aria-label="Dialog Input" />
      </Dialog>
    </div>
  );
}

function UncontrolledDialogHarness() {
  return (
    <Dialog>
      <DialogTrigger render={<Button>Open Uncontrolled</Button>} />
      <DialogContent>
        <DialogTitle>Uncontrolled Title</DialogTitle>
        <DialogDescription>Uncontrolled Description</DialogDescription>
        <input aria-label="Uncontrolled Input" />
        <DialogClose render={<Button>Done</Button>} />
      </DialogContent>
    </Dialog>
  );
}

function ToastHarness() {
  const { showToast } = useToast();
  const actionSpy = vi.fn();
  return (
    <div>
      <Button onClick={() => showToast('Saved', 'success')}>Short Toast</Button>
      <Button
        onClick={() =>
          showToast(
            'Unable to reach https://daemon.internal.example.com/v1/sessions/1234567890/stream because TLS handshake timed out.',
            'error',
            { label: 'Retry', onClick: actionSpy },
          )
        }
      >
        Long Toast
      </Button>
      <Button onClick={() => showToast('Check disk space', 'warning')}>Warning Toast</Button>
      <Button onClick={() => showToast('Syncing workspace', 'info')}>Info Toast</Button>
    </div>
  );
}

describe('Dialog & Toast Motion, positioning, sizing & Stained Glass styling', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it('animates controlled Dialog enter and waits for exit transition before unmounting', async () => {
    const user = userEvent.setup();
    render(<ControlledDialogHarness />);

    await user.click(screen.getByRole('button', { name: 'Open Controlled' }));

    const popup = await screen.findByRole('dialog');
    const overlay = document.querySelector('[data-slot="dialog-overlay"]') as HTMLElement;
    expect(overlay).toBeInTheDocument();

    // Wait for starting-style frame to clear into open resting state
    await waitFor(() => {
      expect(popup).toHaveAttribute('data-open');
      expect(popup).not.toHaveAttribute('data-starting-style');
    });

    // Verify Stained Glass + vertical-offset/scale/opacity + reduced-motion classes
    expect(popup.className).toContain('glass-pane-elevated');
    expect(popup.className).toContain('border-0');
    expect(popup.className).not.toContain('inset_0_1px_0');
    expect(popup.className).toContain('transition-[transform,opacity]');
    expect(popup.className).toContain('data-[starting-style]:opacity-0');
    expect(popup.className).toContain('data-[ending-style]:opacity-0');
    expect(popup.className).toContain('translate3d(0,8px,0)');
    expect(popup.className).toContain('translate3d(0,6px,0)');
    expect(popup.className).toContain('scale(0.96)');
    expect(popup.className).toContain('motion-reduce:transition-none');
    expect(overlay.className).toContain('transition-opacity');
    expect(overlay.className).toContain('data-[starting-style]:opacity-0');
    expect(overlay.className).toContain('data-[ending-style]:opacity-0');
    expect(overlay.className).toContain('motion-reduce:transition-none');

    // Mock active CSS exit animation on popup to verify Base UI keeps it mounted until finished
    const deferred = createDeferredAnimation();
    vi.spyOn(popup, 'getAnimations').mockReturnValue([deferred.anim]);

    await user.click(screen.getByRole('button', { name: 'Close Action' }));

    await waitFor(() => {
      expect(popup).toHaveAttribute('data-ending-style');
      expect(popup).toHaveAttribute('data-closed');
    });
    expect(screen.getByText('Controlled Title')).toBeInTheDocument();
    expect(overlay).toHaveAttribute('data-ending-style');

    // Resolving the animation finishes the exit lifecycle and unmounts the dialog
    await act(async () => {
      deferred.finish();
      await deferred.anim.finished;
    });

    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
  });

  it('supports uncontrolled Dialog mount/exit motion, focus management, Escape & outside click', async () => {
    const user = userEvent.setup();
    render(<UncontrolledDialogHarness />);

    const trigger = screen.getByRole('button', { name: 'Open Uncontrolled' });
    await user.click(trigger);

    const popup = await screen.findByRole('dialog');
    const input = screen.getByLabelText('Uncontrolled Input');
    await waitFor(() => {
      expect(popup.contains(document.activeElement)).toBe(true);
    });
    expect(input).toBeInTheDocument();

    const deferred = createDeferredAnimation();
    vi.spyOn(popup, 'getAnimations').mockReturnValue([deferred.anim]);

    await user.keyboard('{Escape}');

    await waitFor(() => {
      expect(popup).toHaveAttribute('data-ending-style');
    });
    expect(screen.getByText('Uncontrolled Title')).toBeInTheDocument();

    await act(async () => {
      deferred.finish();
      await deferred.anim.finished;
    });

    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });

    // Reopen and close via backdrop outside-click
    await user.click(trigger);
    await screen.findByRole('dialog');
    const overlay = document.querySelector('[data-slot="dialog-overlay"]') as HTMLElement;
    await user.click(overlay);
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
  });

  it('prevents Escape dismissal when dismissible is false', async () => {
    const user = userEvent.setup();
    render(<ControlledDialogHarness dismissible={false} />);

    await user.click(screen.getByRole('button', { name: 'Open Controlled' }));
    await screen.findByRole('dialog');

    await user.keyboard('{Escape}');
    expect(screen.getByRole('dialog')).toBeInTheDocument();
  });

  it('renders Toast viewport at top-center clearing macOS titlebar with pointer-events isolation and dynamic w-fit sizing', async () => {
    const user = userEvent.setup();
    render(
      <RideMotionProvider>
        <ToastProvider>
          <ToastHarness />
        </ToastProvider>
      </RideMotionProvider>,
    );

    const viewport = document.querySelector('[data-slot="toast-viewport"]') as HTMLElement;
    expect(viewport).toBeInTheDocument();
    expect(viewport.className).toContain('fixed');
    expect(viewport.className).toContain('inset-x-0');
    expect(viewport.className).toContain('top-[max(3rem,calc(var(--inset-top,0px)+0.75rem))]');
    expect(viewport.className).toContain('items-center');
    expect(viewport.className).toContain('pointer-events-none');
    expect(viewport.className).not.toContain('bottom-');

    await user.click(screen.getByRole('button', { name: 'Short Toast' }));
    const shortToast = await screen.findByRole('status');
    expect(shortToast).toHaveTextContent('Saved');
    expect(shortToast).toHaveAttribute('data-severity', 'success');
    expect(shortToast.className).toContain('pointer-events-auto');
    expect(shortToast.className).toContain('w-fit');
    expect(shortToast.className).toContain('max-w-[min(420px,calc(100vw-2rem))]');
    expect(shortToast.className).toContain('glass-pane-elevated');
    expect(shortToast.className).toContain('border-0');
    expect(shortToast.className).not.toContain('inset_0_1px_0');

    // Trigger long toast with action & warning toast; max 3 stack cleanly
    await user.click(screen.getByRole('button', { name: 'Long Toast' }));
    await user.click(screen.getByRole('button', { name: 'Warning Toast' }));
    const statuses = screen.getAllByRole('status');
    expect(statuses).toHaveLength(3);

    const longToast = statuses[1];
    expect(longToast).toHaveAttribute('data-severity', 'error');
    const messageSpan = longToast.querySelector('span');
    expect(messageSpan?.className).toContain('min-w-0');
    expect(messageSpan?.className).toContain('flex-1');
    expect(messageSpan?.className).toContain('break-words');
    expect(longToast.querySelector('button[aria-label="Dismiss"]') ?? longToast.querySelector('button[title="Dismiss"]')).toBeTruthy();

    // Clicking action dismisses its toast
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(() => {
      expect(screen.getAllByRole('status')).toHaveLength(2);
    });

    // Verify top-down Motion constants and reduced-motion variant
    expect(TOAST_MOTION.initial.y).toBeLessThan(0);
    expect(TOAST_MOTION.exit.y).toBeLessThan(0);
    expect(TOAST_MOTION.initial.scale).toBeLessThan(1);
    expect(TOAST_MOTION.reduced.initial).toEqual({ opacity: 0 });
  });

  it('auto-dismisses Toast after timeout and clears timers cleanly', () => {
    vi.useFakeTimers();

    function AutoTrigger() {
      const { showToast } = useToast();
      return <Button onClick={() => showToast('Auto toast', 'info')}>Trigger</Button>;
    }

    render(
      <ToastProvider>
        <AutoTrigger />
      </ToastProvider>,
    );

    act(() => {
      screen.getByRole('button', { name: 'Trigger' }).click();
    });
    expect(screen.getByRole('status')).toHaveTextContent('Auto toast');

    act(() => {
      vi.advanceTimersByTime(4000);
    });
    expect(screen.queryByRole('status')).not.toBeInTheDocument();
  });

  it('honors prefers-reduced-motion for Toast', async () => {
    const spy = vi.spyOn(window, 'matchMedia').mockImplementation(
      (query: string) =>
        ({
          matches: query.includes('prefers-reduced-motion'),
          media: query,
          onchange: null,
          addListener: vi.fn(),
          removeListener: vi.fn(),
          addEventListener: vi.fn(),
          removeEventListener: vi.fn(),
          dispatchEvent: vi.fn(),
        }) as unknown as MediaQueryList,
    );

    const user = userEvent.setup();
    render(
      <RideMotionProvider>
        <ToastProvider>
          <ToastHarness />
        </ToastProvider>
      </RideMotionProvider>,
    );

    await user.click(screen.getByRole('button', { name: 'Info Toast' }));
    const toast = await screen.findByRole('status');
    expect(toast).toHaveAttribute('data-severity', 'info');
    expect(toast).toHaveTextContent('Syncing workspace');
    expect(spy).toHaveBeenCalledWith('(prefers-reduced-motion: reduce)');
  });
});
