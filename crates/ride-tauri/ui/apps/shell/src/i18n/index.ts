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

if (import.meta.hot) {
  import.meta.hot.accept(['./en.json', './zh.json'], ([nextEn, nextZh]) => {
    if (nextEn?.default) {
      i18n.addResourceBundle('en', 'translation', nextEn.default, true, true);
    }
    if (nextZh?.default) {
      i18n.addResourceBundle('zh', 'translation', nextZh.default, true, true);
    }
    void i18n.changeLanguage(i18n.language);
  });
}

export default i18n;
