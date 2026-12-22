import type { ReactNode } from 'react';
import { LazyMotion, MotionConfig } from 'motion/react';

const loadMotionFeatures = () => import('../lib/motionFeatures').then((mod) => mod.default);

export function RideMotionProvider({ children }: { children: ReactNode }) {
  return (
    <MotionConfig reducedMotion="user">
      <LazyMotion features={loadMotionFeatures} strict>
        {children}
      </LazyMotion>
    </MotionConfig>
  );
}
