import { describe, expect, it } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import { ViewLayer } from '../components/ViewLayer';

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

function layer(active: boolean) {
  return (
    <ViewLayer active={active} testId="layer">
      <div>Body</div>
    </ViewLayer>
  );
}

describe('ViewLayer gone state', () => {
  it('clears the hidden state whenever the layer becomes shown again', async () => {
    const { rerender } = render(layer(false));
    expect(screen.getByTestId('layer').style.visibility).toBe('hidden');

    rerender(layer(true));
    await waitFor(() => expect(screen.getByTestId('layer').style.visibility).toBe('visible'));
    expect(screen.getByTestId('layer')).toHaveAttribute('data-view-active', 'true');

    rerender(layer(false));
    await sleep(400);
    await waitFor(() => expect(screen.getByTestId('layer').style.visibility).toBe('hidden'));

    rerender(layer(true));
    await waitFor(() => expect(screen.getByTestId('layer').style.visibility).toBe('visible'));
  });

  it('stays visible after rapid hide/show toggles inside the exit window', async () => {
    const { rerender } = render(layer(true));
    expect(screen.getByTestId('layer').style.visibility).toBe('visible');

    for (let i = 0; i < 3; i++) {
      rerender(layer(false));
      await sleep(30);
      rerender(layer(true));
      await sleep(30);
    }

    await waitFor(() => expect(screen.getByTestId('layer').style.visibility).toBe('visible'));
    await sleep(400);
    expect(screen.getByTestId('layer').style.visibility).toBe('visible');
    expect(screen.getByTestId('layer')).toHaveAttribute('data-view-active', 'true');
    expect(screen.getByTestId('layer')).not.toHaveAttribute('inert');
  });
});
