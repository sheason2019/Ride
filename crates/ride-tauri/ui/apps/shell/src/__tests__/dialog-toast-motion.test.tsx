import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  Button,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  DIALOG_MOTION,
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

function ControlledDialogHarness({
  dismissible = true,
  clearTitleOnClose = false,
}: {
  dismissible?: boolean;
  clearTitleOnClose?: boolean;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div>
      <Button onClick={() => setOpen(true)}>Open Controlled</Button>
      <Dialog
        open={open}
        onOpenChange={setOpen}
        dismissible={dismissible}
        title={clearTitleOnClose && !open ? undefined : 'Controlled Title'}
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
            'Unable to reach https://central.internal.example.com/v1/sessions/1234567890/stream because TLS handshake timed out.',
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

  it('animates controlled Dialog enter and keeps popup visible during exit before unmounting', async () => {
    const user = userEvent.setup();
    render(
      <RideMotionProvider>
        <ControlledDialogHarness />
      </RideMotionProvider>,
    );

    // Ensure LazyMotion async domMax features have loaded before opening
    await act(async () => {
      await new Promise((r) => setTimeout(r, 30));
    });

    await user.click(screen.getByRole('button', { name: 'Open Controlled' }));

    const popup = await screen.findByRole('dialog');
    const overlay = document.querySelector('[data-slot="dialog-overlay"]') as HTMLElement;
    const overlayBackdrop = document.querySelector(
      '[data-slot="dialog-overlay-backdrop"]',
    ) as HTMLElement;
    const motionEl = document.querySelector('[data-slot="dialog-motion"]') as HTMLElement;
    const viewport = document.querySelector('[data-slot="dialog-viewport"]') as HTMLElement;
    expect(overlay).toBeInTheDocument();
    expect(overlayBackdrop).toBeInTheDocument();
    expect(motionEl).toBeInTheDocument();
    expect(viewport).toBeInTheDocument();

    // Verify flex viewport centering (no -translate-x-1/2 / -translate-y-1/2 conflicting with m.div)
    expect(viewport.className).toContain('fixed');
    expect(viewport.className).toContain('inset-0');
    expect(viewport.className).toContain('flex');
    expect(viewport.className).toContain('items-center');
    expect(viewport.className).toContain('justify-center');
    expect(viewport.className).toContain('pointer-events-none');

    // Verify Stained Glass styling lives directly on the animating m.div (never behind a Backdrop Root ancestor)
    expect(popup.className).not.toContain('glass-pane-overlay');
    expect(popup.contains(motionEl)).toBe(true);
    expect(motionEl.className).toContain('glass-pane-overlay');
    expect(motionEl.className).toContain('pointer-events-auto');
    expect(motionEl.className).not.toContain('inset_0_1px_0');
    expect(motionEl.className).not.toContain('-translate-x-1/2');
    expect(motionEl.className).not.toContain('-translate-y-1/2');

    // Verify no ancestor of dialog-motion creates a Backdrop Root
    let ancestor: HTMLElement | null = motionEl.parentElement;
    while (ancestor && ancestor !== document.body) {
      const s = getComputedStyle(ancestor);
      expect(s.opacity === '' || s.opacity === '1').toBe(true);
      expect(s.transform === '' || s.transform === 'none').toBe(true);
      expect(s.filter === '' || s.filter === 'none').toBe(true);
      expect(s.isolation === '' || s.isolation === 'auto').toBe(true);
      ancestor = ancestor.parentElement;
    }

    // Enter animation settles to full opacity and keeps GPU translateZ(0) transform
    await waitFor(() => {
      expect(motionEl.style.opacity).toBe('1');
      expect(overlayBackdrop.style.opacity).toBe('1');
    });
    expect(motionEl.style.transform).toMatch(/translateZ\(0(px)?\)/);

    // Verify DIALOG_MOTION constants
    expect(DIALOG_MOTION.popup.initial).toEqual({ opacity: 0, y: 14, scale: 0.94 });
    expect(DIALOG_MOTION.popup.exit).toMatchObject({ opacity: 0, y: 10, scale: 0.95 });
    expect(DIALOG_MOTION.overlay.initial).toEqual({ opacity: 0 });
    expect(DIALOG_MOTION.overlay.exit).toMatchObject({ opacity: 0 });

    // Close dialog: popup and overlay must remain mounted & NOT hidden during exit animation
    await user.click(screen.getByRole('button', { name: 'Close Action' }));

    expect(document.querySelector('[data-slot="dialog-content"]')).toBeInTheDocument();
    expect(document.querySelector('[data-slot="dialog-overlay"]')).toBeInTheDocument();
    expect(popup.hasAttribute('hidden')).toBe(false);
    expect(overlay.hasAttribute('hidden')).toBe(false);
    expect(screen.getByText('Controlled Title')).toBeInTheDocument();

    // After exit transition duration completes, AnimatePresence unmounts both
    await waitFor(
      () => {
        expect(document.querySelector('[data-slot="dialog-content"]')).not.toBeInTheDocument();
        expect(document.querySelector('[data-slot="dialog-overlay"]')).not.toBeInTheDocument();
      },
      { timeout: 1000 },
    );
  });

  it('preserves exiting Dialog content even when caller nulls title/content on close', async () => {
    const user = userEvent.setup();
    render(
      <RideMotionProvider>
        <ControlledDialogHarness clearTitleOnClose />
      </RideMotionProvider>,
    );

    await act(async () => {
      await new Promise((r) => setTimeout(r, 30));
    });

    await user.click(screen.getByRole('button', { name: 'Open Controlled' }));
    await screen.findByText('Controlled Title');

    await user.click(screen.getByRole('button', { name: 'Close Action' }));

    // AnimatePresence retains the last rendered tree during exit
    expect(screen.getByText('Controlled Title')).toBeInTheDocument();
    expect(document.querySelector('[data-slot="dialog-content"]')).toBeInTheDocument();

    await waitFor(
      () => {
        expect(document.querySelector('[data-slot="dialog-content"]')).not.toBeInTheDocument();
      },
      { timeout: 1000 },
    );
  });

  it('supports uncontrolled Dialog mount/exit motion, focus management, Escape & outside click', async () => {
    const user = userEvent.setup();
    render(
      <RideMotionProvider>
        <UncontrolledDialogHarness />
      </RideMotionProvider>,
    );

    await act(async () => {
      await new Promise((r) => setTimeout(r, 30));
    });

    const trigger = screen.getByRole('button', { name: 'Open Uncontrolled' });
    await user.click(trigger);

    const popup = await screen.findByRole('dialog');
    const input = screen.getByLabelText('Uncontrolled Input');
    await waitFor(() => {
      expect(popup.contains(document.activeElement)).toBe(true);
    });
    expect(input).toBeInTheDocument();

    await user.keyboard('{Escape}');

    // Still mounted right after Escape while exit animation plays
    expect(document.querySelector('[data-slot="dialog-content"]')).toBeInTheDocument();
    expect(screen.getByText('Uncontrolled Title')).toBeInTheDocument();

    await waitFor(
      () => {
        expect(document.querySelector('[data-slot="dialog-content"]')).not.toBeInTheDocument();
      },
      { timeout: 1000 },
    );

    // Reopen and close via backdrop outside-click
    await user.click(trigger);
    await screen.findByRole('dialog');
    const overlay = document.querySelector('[data-slot="dialog-overlay"]') as HTMLElement;
    await user.click(overlay);
    await waitFor(
      () => {
        expect(document.querySelector('[data-slot="dialog-content"]')).not.toBeInTheDocument();
      },
      { timeout: 1000 },
    );
  });

  it('prevents Escape dismissal when dismissible is false', async () => {
    const user = userEvent.setup();
    render(
      <RideMotionProvider>
        <ControlledDialogHarness dismissible={false} />
      </RideMotionProvider>,
    );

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
    expect(viewport.className).toContain('ride-toast-viewport');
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
    expect(shortToast.className).toContain('glass-pane-overlay');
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

  it('honors prefers-reduced-motion for both Dialog and Toast', async () => {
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
          <ControlledDialogHarness />
        </ToastProvider>
      </RideMotionProvider>,
    );

    await user.click(screen.getByRole('button', { name: 'Info Toast' }));
    const toast = await screen.findByRole('status');
    expect(toast).toHaveAttribute('data-severity', 'info');
    expect(toast).toHaveTextContent('Syncing workspace');

    await user.click(screen.getByRole('button', { name: 'Open Controlled' }));
    expect(await screen.findByRole('dialog')).toBeInTheDocument();
    expect(spy).toHaveBeenCalledWith('(prefers-reduced-motion: reduce)');
  });

  it('portals Toast viewport to document.body outside #root so open Dialog scrims never blur or occlude toasts', async () => {
    const rootEl = document.createElement('div');
    rootEl.id = 'root';
    document.body.appendChild(rootEl);

    function DialogWithToastHarness() {
      const { showToast } = useToast();
      return (
        <>
          <Dialog open title="Delete agent?" description="Cannot be undone.">
            <Button onClick={() => showToast('Delete failed', 'error')}>Confirm Delete</Button>
          </Dialog>
        </>
      );
    }

    const user = userEvent.setup();
    const view = render(
      <RideMotionProvider>
        <ToastProvider>
          <DialogWithToastHarness />
        </ToastProvider>
      </RideMotionProvider>,
      { container: rootEl },
    );

    try {
      await screen.findByRole('dialog');
      await user.click(screen.getByRole('button', { name: 'Confirm Delete' }));

      const viewport = document.querySelector('[data-slot="toast-viewport"]') as HTMLElement;
      const overlay = document.querySelector('[data-slot="dialog-overlay"]') as HTMLElement;
      expect(viewport).toBeInTheDocument();
      expect(viewport.parentElement).toBe(document.body);
      expect(rootEl.contains(viewport)).toBe(false);
      expect(viewport.className).toContain('z-70');
      expect(overlay.className).toContain('z-[55]');
      expect(viewport.getAttribute('aria-hidden')).toBeNull();
      expect(await screen.findByRole('status')).toHaveTextContent('Delete failed');
    } finally {
      view.unmount();
      rootEl.remove();
    }
  });

  it('animates Collapsible context and standalone CollapsibleContent disclosures with aria linking and inert exit', async () => {
    const user = userEvent.setup();

    function CollapsibleHarness() {
      const [standaloneOpen, setStandaloneOpen] = useState(false);
      return (
        <div>
          <Collapsible>
            <CollapsibleTrigger>Toggle Accordion</CollapsibleTrigger>
            <CollapsibleContent data-testid="ctx-accordion-panel">
              <div>Accordion body</div>
            </CollapsibleContent>
          </Collapsible>

          <Button onClick={() => setStandaloneOpen((v) => !v)}>Toggle Standalone</Button>
          <CollapsibleContent open={standaloneOpen} data-testid="standalone-accordion">
            <div>Standalone body</div>
          </CollapsibleContent>
        </div>
      );
    }

    render(
      <RideMotionProvider>
        <CollapsibleHarness />
      </RideMotionProvider>,
    );

    const trigger = screen.getByRole('button', { name: 'Toggle Accordion' });
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByTestId('ctx-accordion-panel')).not.toBeInTheDocument();

    await user.click(trigger);
    const panel = await screen.findByTestId('ctx-accordion-panel');
    expect(trigger).toHaveAttribute('aria-expanded', 'true');
    expect(trigger.getAttribute('aria-controls')).toBe(panel.id);
    expect(panel).toHaveClass('overflow-hidden');
    expect(panel).toHaveAttribute('data-state', 'open');

    await user.click(trigger);
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
    await waitFor(() => {
      expect(screen.queryByTestId('ctx-accordion-panel')).not.toBeInTheDocument();
    });

    const standaloneBtn = screen.getByRole('button', { name: 'Toggle Standalone' });
    expect(screen.queryByTestId('standalone-accordion')).not.toBeInTheDocument();
    await user.click(standaloneBtn);
    expect(await screen.findByTestId('standalone-accordion')).toHaveTextContent('Standalone body');
    await user.click(standaloneBtn);
    await waitFor(() => {
      expect(screen.queryByTestId('standalone-accordion')).not.toBeInTheDocument();
    });
  });
});
