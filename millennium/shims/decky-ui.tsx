import React from "react";

function api(): any {
  return (window as any).MILLENNIUM_API ?? {};
}

export const staticClasses = new Proxy<Record<string, string>>(
  {},
  {
    get(_target, prop: string) {
      return api().staticClasses?.[prop] ?? "";
    },
  }
);

export const Router = new Proxy<any>(
  {},
  {
    get(_target, prop: string) {
      return api().Router?.[prop];
    },
  }
);

export const PanelSection: React.FC<{ title?: string; children?: React.ReactNode }> = ({
  title,
  children,
}) => {
  const Native = api().PanelSection;
  if (Native) {
    return <Native title={title}>{children}</Native>;
  }
  return (
    <div style={{ marginBottom: 14 }}>
      {title && (
        <div
          style={{
            fontSize: "12px",
            fontWeight: 700,
            letterSpacing: "0.06em",
            textTransform: "uppercase",
            opacity: 0.72,
            marginBottom: 8,
            paddingBottom: 4,
            borderBottom: "1px solid rgba(255,255,255,0.1)",
          }}
        >
          {title}
        </div>
      )}
      <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>{children}</div>
    </div>
  );
};

export const PanelSectionRow: React.FC<{ children?: React.ReactNode }> = ({ children }) => {
  const Native = api().PanelSectionRow;
  if (Native) {
    return <Native>{children}</Native>;
  }
  return <div style={{ width: "100%" }}>{children}</div>;
};

export const ButtonItem: React.FC<any> = ({
  children,
  onClick,
  disabled,
  layout,
  ...rest
}) => {
  const Native = api().ButtonItem;
  if (Native) {
    return (
      <Native layout={layout} disabled={disabled} onClick={onClick} {...rest}>
        {children}
      </Native>
    );
  }
  return (
    <button
      type="button"
      disabled={Boolean(disabled)}
      onClick={onClick}
      style={{
        width: "100%",
        padding: "8px 12px",
        borderRadius: "4px",
        border: "1px solid rgba(255,255,255,0.16)",
        background: "rgba(255,255,255,0.10)",
        color: "#ffffff",
        fontSize: "13px",
        fontWeight: 600,
        cursor: disabled ? "default" : "pointer",
        opacity: disabled ? 0.5 : 1,
      }}
    >
      {children}
    </button>
  );
};

export const ToggleField: React.FC<any> = ({
  label,
  description,
  checked,
  disabled,
  onChange,
  ...rest
}) => {
  const Native = api().ToggleField;
  if (Native) {
    return (
      <Native
        label={label}
        description={description}
        checked={checked}
        disabled={disabled}
        onChange={onChange}
        {...rest}
      />
    );
  }
  return (
    <label
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 10,
        padding: "6px 0",
        cursor: disabled ? "default" : "pointer",
      }}
    >
      <div style={{ flex: 1 }}>
        <div style={{ fontSize: "13px", fontWeight: 600 }}>{label}</div>
        {description && <div style={{ fontSize: "11px", opacity: 0.7 }}>{description}</div>}
      </div>
      <input
        type="checkbox"
        checked={Boolean(checked)}
        disabled={Boolean(disabled)}
        onChange={(e) => onChange?.(e.target.checked)}
      />
    </label>
  );
};

export const DropdownItem: React.FC<any> = ({
  label,
  description,
  rgOptions,
  selectedOption,
  disabled,
  onChange,
  ...rest
}) => {
  const Native = api().DropdownItem;
  if (Native) {
    return (
      <Native
        label={label}
        description={description}
        rgOptions={rgOptions}
        selectedOption={selectedOption}
        disabled={disabled}
        onChange={onChange}
        {...rest}
      />
    );
  }
  const options: Array<{ data: any; label: string }> = rgOptions ?? [];
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 4, padding: "4px 0" }}>
      {label && <div style={{ fontSize: "13px", fontWeight: 600 }}>{label}</div>}
      {description && <div style={{ fontSize: "11px", opacity: 0.7 }}>{description}</div>}
      <select
        disabled={Boolean(disabled)}
        value={String(selectedOption ?? "")}
        onChange={(e) => {
          const found = options.find((o) => String(o.data) === e.target.value);
          if (found) onChange?.(found);
        }}
        style={{
          width: "100%",
          padding: "6px 8px",
          borderRadius: "4px",
          background: "#1b2838",
          color: "#ffffff",
          border: "1px solid rgba(255,255,255,0.18)",
        }}
      >
        {options.map((opt) => (
          <option key={String(opt.data)} value={String(opt.data)}>
            {opt.label}
          </option>
        ))}
      </select>
    </div>
  );
};

export const SliderField: React.FC<any> = ({
  label,
  description,
  value,
  min,
  max,
  step,
  showValue,
  valueSuffix,
  disabled,
  onChange,
  ...rest
}) => {
  const Native = api().SliderField;
  if (Native) {
    return (
      <Native
        label={label}
        description={description}
        value={value}
        min={min}
        max={max}
        step={step}
        showValue={showValue}
        valueSuffix={valueSuffix}
        disabled={disabled}
        onChange={onChange}
        {...rest}
      />
    );
  }
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 4, padding: "4px 0" }}>
      <div style={{ display: "flex", justifyContent: "space-between", fontSize: "13px" }}>
        <span style={{ fontWeight: 600 }}>{label}</span>
        {showValue && (
          <span style={{ opacity: 0.85 }}>
            {value}
            {valueSuffix ?? ""}
          </span>
        )}
      </div>
      {description && <div style={{ fontSize: "11px", opacity: 0.7 }}>{description}</div>}
      <input
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={Boolean(disabled)}
        onChange={(e) => onChange?.(Number(e.target.value))}
        style={{ width: "100%" }}
      />
    </div>
  );
};
