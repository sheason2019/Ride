import type { Transition } from 'motion/react';

export const EASE_OUT_QUINT = [0.23, 1, 0.32, 1] as const;
export const EASE_DRAWER = [0.32, 0.72, 0, 1] as const;

export const SPRING_SNAP = {
  type: 'spring',
  visualDuration: 0.16,
  bounce: 0,
} as const satisfies Transition;

export const SPRING_SELECT = {
  type: 'spring',
  visualDuration: 0.24,
  bounce: 0.12,
} as const satisfies Transition;

export const SPRING_DISCLOSURE = {
  enter: {
    duration: 0.2,
    ease: EASE_OUT_QUINT,
  } satisfies Transition,
  exit: {
    duration: 0.13,
    ease: EASE_OUT_QUINT,
  } satisfies Transition,
} as const;

export const DRILL_DOWN_TRANSITION = {
  enter: {
    duration: 0.2,
    ease: EASE_OUT_QUINT,
  } satisfies Transition,
  exit: {
    duration: 0.15,
    ease: EASE_OUT_QUINT,
  } satisfies Transition,
} as const;

export const DRILL_SLIDE_VARIANTS = {
  initial: (dir: number) => ({ opacity: 0, x: dir >= 0 ? 16 : -16 }),
  animate: {
    opacity: 1,
    x: 0,
    transition: DRILL_DOWN_TRANSITION.enter,
  },
  exit: (dir: number) => ({
    opacity: 0,
    x: dir >= 0 ? -12 : 12,
    transition: DRILL_DOWN_TRANSITION.exit,
  }),
};

export const VIEW_SWITCH_TRANSITION = {
  initial: { opacity: 0, scale: 0.985 },
  animate: { opacity: 1, scale: 1 },
  exit: { opacity: 0, scale: 0.985 },
  enter: {
    duration: 0.22,
    ease: EASE_OUT_QUINT,
  } satisfies Transition,
  exitTransition: {
    duration: 0.14,
    ease: EASE_OUT_QUINT,
  } satisfies Transition,
} as const;

export const DIALOG_MOTION = {
  overlay: {
    initial: { opacity: 0 },
    animate: {
      opacity: 1,
      transition: {
        duration: 0.22,
        ease: [0.2, 0.85, 0.25, 1] as const,
      } satisfies Transition,
    },
    exit: {
      opacity: 0,
      transition: {
        duration: 0.18,
        ease: [0.4, 0, 0.2, 1] as const,
      } satisfies Transition,
    },
  },
  popup: {
    initial: { opacity: 0, y: 14, scale: 0.94 },
    animate: {
      opacity: 1,
      y: 0,
      scale: 1,
      transition: {
        duration: 0.25,
        ease: [0.2, 0.85, 0.25, 1] as const,
      } satisfies Transition,
    },
    exit: {
      opacity: 0,
      y: 10,
      scale: 0.95,
      transition: {
        duration: 0.18,
        ease: [0.4, 0, 0.2, 1] as const,
      } satisfies Transition,
    },
  },
  reduced: {
    overlayInitial: { opacity: 0 },
    overlayAnimate: {
      opacity: 1,
      transition: { duration: 0.08 } satisfies Transition,
    },
    overlayExit: {
      opacity: 0,
      transition: { duration: 0.08 } satisfies Transition,
    },
    popupInitial: { opacity: 0 },
    popupAnimate: {
      opacity: 1,
      transition: { duration: 0.08 } satisfies Transition,
    },
    popupExit: {
      opacity: 0,
      transition: { duration: 0.08 } satisfies Transition,
    },
  },
} as const;

export const TOAST_MOTION = {
  initial: { opacity: 0, y: -14, scale: 0.96 },
  animate: {
    opacity: 1,
    y: 0,
    scale: 1,
    transition: {
      duration: 0.22,
      ease: EASE_OUT_QUINT,
    } satisfies Transition,
  },
  exit: {
    opacity: 0,
    y: -10,
    scale: 0.97,
    transition: {
      duration: 0.14,
      ease: EASE_OUT_QUINT,
    } satisfies Transition,
  },
  layout: {
    duration: 0.2,
    ease: EASE_OUT_QUINT,
  } satisfies Transition,
  reduced: {
    initial: { opacity: 0 },
    animate: {
      opacity: 1,
      transition: { duration: 0.08 } satisfies Transition,
    },
    exit: {
      opacity: 0,
      transition: { duration: 0.08 } satisfies Transition,
    },
  },
} as const;

export const rideMotion = {
  snap: SPRING_SNAP,
  selection: SPRING_SELECT,
  panelEnter: SPRING_DISCLOSURE.enter,
  panelExit: SPRING_DISCLOSURE.exit,
  drillEnter: DRILL_DOWN_TRANSITION.enter,
  drillExit: DRILL_DOWN_TRANSITION.exit,
  stage: VIEW_SWITCH_TRANSITION.enter,
  toastEnter: TOAST_MOTION.animate.transition,
  toastExit: TOAST_MOTION.exit.transition,
} as const;
