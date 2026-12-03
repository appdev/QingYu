import enMessages from "./locales/en.ts";
import zhCnMessages from "./locales/zh-CN.ts";
import type { AppLanguage, I18nKey, LocaleMessages } from "./locales/types.ts";

export type { AppLanguage, I18nKey };

export const supportedLanguages: Array<{
  code: AppLanguage;
  label: string;
}> = [
  { code: "en", label: "English" },
  { code: "zh-CN", label: "简体中文" },
  { code: "zh-TW", label: "繁體中文" },
  { code: "ja", label: "日本語" },
  { code: "ko", label: "한국어" },
  { code: "fr", label: "Français" },
  { code: "de", label: "Deutsch" },
  { code: "es", label: "Español" },
  { code: "pt-BR", label: "Português (Brasil)" },
  { code: "it", label: "Italiano" },
  { code: "ru", label: "Русский" }
];

const aiTranslationLanguageNames: Record<AppLanguage, string> = {
  de: "German",
  en: "English",
  es: "Spanish",
  fr: "French",
  it: "Italian",
  ja: "Japanese",
  ko: "Korean",
  "pt-BR": "Brazilian Portuguese",
  ru: "Russian",
  "zh-CN": "Simplified Chinese",
  "zh-TW": "Traditional Chinese"
};

// 中英文随首屏打包，其余语言各占一个 chunk，切到该语言时再加载。
const dictionaries: Partial<Record<AppLanguage, LocaleMessages>> = {
  en: enMessages,
  "zh-CN": zhCnMessages
};

const localeLoaders: Record<Exclude<AppLanguage, "en" | "zh-CN">, () => Promise<{ default: LocaleMessages }>> = {
  "zh-TW": () => import("./locales/zh-TW.ts"),
  ja: () => import("./locales/ja.ts"),
  ko: () => import("./locales/ko.ts"),
  fr: () => import("./locales/fr.ts"),
  de: () => import("./locales/de.ts"),
  es: () => import("./locales/es.ts"),
  "pt-BR": () => import("./locales/pt-BR.ts"),
  it: () => import("./locales/it.ts"),
  ru: () => import("./locales/ru.ts")
};

const pendingLocales = new Map<AppLanguage, Promise<void>>();

export function isLanguageLoaded(language: AppLanguage) {
  return Object.hasOwn(dictionaries, language);
}

/** 加载失败时记一份空词典，界面退回英文，下次启动再试。 */
export function loadLanguage(language: AppLanguage): Promise<void> {
  if (isLanguageLoaded(language)) return Promise.resolve();
  let pending = pendingLocales.get(language);
  if (!pending) {
    pending = localeLoaders[language as keyof typeof localeLoaders]()
      .then((module) => { dictionaries[language] = module.default; })
      .catch((error: unknown) => {
        console.warn(`界面语言 ${language} 加载失败，先用英文`, error);
        dictionaries[language] = {};
      })
      .finally(() => pendingLocales.delete(language));
    pendingLocales.set(language, pending);
  }
  return pending;
}

export function isAppLanguage(value: unknown): value is AppLanguage {
  return supportedLanguages.some((language) => language.code === value);
}

export function aiTranslationLanguageName(language: AppLanguage | null | undefined) {
  if (!language) return "English";

  return aiTranslationLanguageNames[language] ?? "English";
}

export function t(language: AppLanguage, key: string) {
  const i18nKey = key as I18nKey;

  return dictionaries[language]?.[i18nKey] ?? enMessages[i18nKey] ?? key;
}
