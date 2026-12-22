import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { resolveLocale, resolveSystemLocale, type LocalePreference } from '@ride/sdk';
import en from './en.json';
import zh from './zh.json';

export { resolveLocale, resolveSystemLocale, type LocalePreference };

if (!i18n.isInitialized) {
  void i18n.use(initReactI18next).init({
    resources: {
      en: { translation: en },
      zh: { translation: zh },
    },
    lng: resolveSystemLocale(),
    fallbackLng: 'en',
    interpolation: {
      escapeValue: false,
    },
  });
}

export default i18n;
