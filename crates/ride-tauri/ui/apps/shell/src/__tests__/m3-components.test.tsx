import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import {
  Button,
  Card,
  Chip,
  Dialog,
  IconButton,
  LinearProgress,
  List,
  ListItem,
  PopupMenu,
  ProgressRing,
  Segmented,
  TextField,
  ToastProvider,
  useToast,
} from '@ride/ui';

function ToastTrigger() {
  const { showToast } = useToast();
  return (
    <Button onClick={() => showToast('Saved changes', 'success')}>Show Toast</Button>
  );
}

function InteractiveHarness() {
  const [segment, setSegment] = useState<'a' | 'b'>('a');
  const [chipSelected, setChipSelected] = useState(false);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [text, setText] = useState('');

  return (
    <ToastProvider>
      <Button variant="filled" onClick={() => setDialogOpen(true)}>
        Open Dialog
      </Button>
      <IconButton label="Toggle Star" selected={chipSelected} onClick={() => setChipSelected((v) => !v)}>
        <span>*</span>
      </IconButton>
      <Segmented
        ariaLabel="Mode"
        value={segment}
        onValueChange={setSegment}
        options={[
          { value: 'a', label: 'Alpha' },
          { value: 'b', label: 'Beta' },
        ]}
      />
      <Chip variant="filter" selected={chipSelected} onClick={() => setChipSelected((v) => !v)}>
        Filter Tag
      </Chip>
      <Card variant="elevated">Card Body</Card>
      <TextField
        label="Endpoint"
        value={text}
        onChange={(e) => setText(e.target.value)}
        errorText={text === 'bad' ? 'Invalid URL' : undefined}
      />
      <PopupMenu
        trigger={<Button variant="outlined">Menu</Button>}
        items={[{ id: 'm1', label: 'Action One', onSelect: vi.fn() }]}
      />
      <List>
        <ListItem title="Row One" supporting="Detail" selected onPress={() => {}} />
      </List>
      <LinearProgress value={42} label="Download" />
      <ProgressRing label="Busy" />
      <ToastTrigger />
      <Dialog open={dialogOpen} onOpenChange={setDialogOpen} title="Confirm">
        <p>Dialog body</p>
      </Dialog>
    </ToastProvider>
  );
}

describe('@ride/ui M3 Expressive components', () => {
  it('supports basic interaction across all core M3 components', async () => {
    const user = userEvent.setup();
    render(<InteractiveHarness />);

    await user.click(screen.getByRole('radio', { name: 'Beta' }));
    expect(screen.getByRole('radio', { name: 'Beta' })).toHaveAttribute('aria-checked', 'true');

    const chip = screen.getByRole('button', { name: 'Filter Tag' });
    expect(chip).toHaveAttribute('data-selected', 'false');
    await user.click(chip);
    expect(chip).toHaveAttribute('data-selected', 'true');

    const input = screen.getByLabelText('Endpoint');
    await user.type(input, 'bad');
    expect(screen.getByText('Invalid URL')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Show Toast' }));
    expect(screen.getByRole('status')).toHaveTextContent('Saved changes');

    await user.click(screen.getByRole('button', { name: 'Open Dialog' }));
    expect(screen.getByText('Dialog body')).toBeInTheDocument();
  });

  it('paints a filled button spinner with the button text color, not primary on primary', () => {
    render(
      <>
        <Button variant="filled" leadingIcon={<ProgressRing size={14} />}>
          Installing
        </Button>
        <Button variant="default" leadingIcon={<ProgressRing size={14} />}>
          Saving
        </Button>
        <Button variant="destructive" leadingIcon={<ProgressRing size={14} />}>
          Removing
        </Button>
        <ProgressRing label="Accent busy" className="text-primary" />
      </>,
    );

    for (const name of ['Installing', 'Saving', 'Removing']) {
      const button = screen.getByRole('button', { name });
      const ring = button.querySelector('[role="progressbar"]')!;
      expect(ring.getAttribute('class')?.split(/\s+/)).toContain('ride-spinner');
      expect(ring.getAttribute('class')?.split(/\s+/)).not.toContain('text-primary');
      expect(ring.querySelector('circle')?.getAttribute('stroke')).toBe('currentColor');
      expect(ring.querySelector('path')?.getAttribute('stroke')).toBe('currentColor');
    }
    for (const name of ['Installing', 'Saving']) {
      const classes = screen.getByRole('button', { name }).className.split(/\s+/);
      expect(classes).toContain('bg-primary');
      expect(classes).toContain('text-primary-foreground');
      expect(classes).not.toContain('bg-primary/10');
    }
    expect(
      screen.getByRole('progressbar', { name: 'Accent busy' }).getAttribute('class')?.split(/\s+/),
    ).toContain('text-primary');
  });
});
