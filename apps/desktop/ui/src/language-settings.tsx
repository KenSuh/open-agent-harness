// 한국어: 설정 화면의 언어 선택 — 앱 화면 글자만 바꾸며 settings_set 의 ui.language 로 저장한다. 프로젝트 규칙 파일의 언어는 건드리지 않는다.
import type { ErrorDto } from "./contract";
import { languageChoiceOf, useT, type LanguageChoice } from "./i18n";

/** The language row of the General tab's preferences: its label and help on the left, the choice on the right. */
export function LanguageSettings({
  choice,
  unsaved,
  disabled,
  onChange,
}: {
  choice: LanguageChoice;
  /** Why the current choice is not saved, when it is not. */
  unsaved: ErrorDto | null;
  disabled: boolean;
  onChange: (choice: LanguageChoice) => void;
}) {
  const t = useT();
  return (
    <div className="settings-row language-settings" data-row="language">
      <div className="settings-row-text">
        <label id="language-title" className="settings-row-label" htmlFor="ui-language">{t("Language")}</label>
        <details className="tool-more">
          <summary>{t("Details")}</summary>
          <span id="ui-language-help" className="muted">
            {t("Changes the words in this app only. A project's rules files keep the language they were written in.")}
          </span>
        </details>
      </div>
      <div className="settings-row-action">
        <select
          id="ui-language"
          value={choice}
          disabled={disabled}
          aria-describedby="ui-language-help"
          onChange={(event) => onChange(languageChoiceOf(event.target.value))}
        >
          <option value="auto">{t("Match the system language")}</option>
          <option value="en" lang="en">English</option>
          <option value="ko" lang="ko">한국어</option>
        </select>
      </div>
      <p role="status" className="tool-settings-feedback">
        {unsaved ? (
          <>
            {t("This choice is used until OAH closes. It could not be saved.")}{" "}
            <span translate="no">{unsaved.code}: {unsaved.message}</span>
          </>
        ) : null}
      </p>
    </div>
  );
}
