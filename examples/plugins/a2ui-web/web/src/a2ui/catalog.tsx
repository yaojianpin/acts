/**
 * The a2ui basic catalog, implemented with shadcn/ui components.
 *
 * The component APIs (`TextApi`, `TextFieldApi`, ...) are the basic catalog's
 * own v1.0 definitions, so the declarations the engine's provider emits
 * (createSurface → updateComponents → updateDataModel) validate against the
 * spec unchanged. Only the rendering is ours: every component renders through
 * the shadcn primitives in `@/components/ui`, themed by `src/index.css`.
 *
 * The catalog claims the basic catalog's id, which is the `catalogId` the
 * engine puts on every surface it creates.
 */
import {
  BASIC_FUNCTIONS,
  ButtonApi,
  CardApi,
  ChoicePickerApi,
  ColumnApi,
  RowApi,
  TextApi,
  TextFieldApi,
} from "@a2ui/web_core/v1_0";
import { Catalog } from "@a2ui/web_core";
import { createComponentImplementation } from "@a2ui/react";
import type React from "react";
import { Fragment } from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { cn } from "@/lib/utils";

/** The engine's provider addresses this id on every createSurface. */
export const SHADCN_CATALOG_ID =
  "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";

const ShadcnText = createComponentImplementation(TextApi, ({ props }) => (
  <p
    className={cn(
      "leading-relaxed break-words whitespace-pre-wrap",
      props.variant === "caption"
        ? "text-sm text-muted-foreground"
        : "text-[0.925rem]",
    )}
  >
    {String(props.text ?? "")}
  </p>
));

const ShadcnTextField = createComponentImplementation(
  TextFieldApi,
  ({ props, accessibilityRef, validationErrorsRef }) => {
    const control =
      props.variant === "longText" ? (
        <Textarea
          ref={accessibilityRef as never}
          value={String(props.value ?? "")}
          onChange={(event) => props.setValue(event.target.value)}
          placeholder={props.placeholder}
          aria-invalid={props.isValid === false || undefined}
        />
      ) : (
        <Input
          ref={accessibilityRef as never}
          type={props.variant === "number" ? "number" : "text"}
          value={props.value === undefined || props.value === null ? "" : String(props.value)}
          onChange={(event) =>
            props.setValue(
              props.variant === "number"
                ? event.target.value === ""
                  ? 0
                  : Number(event.target.value)
                : event.target.value,
            )
          }
          placeholder={props.placeholder}
          aria-invalid={props.isValid === false || undefined}
        />
      );
    return (
      <div className="flex flex-col gap-1.5">
        {props.label ? <Label>{props.label}</Label> : null}
        {control}
        {props.validationErrors?.length ? (
          <div ref={validationErrorsRef} className="text-xs text-destructive">
            {props.validationErrors.join(" ")}
          </div>
        ) : null}
      </div>
    );
  },
);

const ShadcnChoicePicker = createComponentImplementation(
  ChoicePickerApi,
  ({ props, accessibilityRef, validationErrorsRef }) => {
    const selected: string[] = props.value ?? [];
    const toggle = (value: string) => {
      const next = props.variant === "multipleSelection"
        ? selected.includes(value)
          ? selected.filter((entry) => entry !== value)
          : [...selected, value]
        : selected[0] === value
          ? []
          : [value];
      props.setValue(next);
    };
    return (
      <div className="flex flex-col gap-1.5">
        {props.label ? <Label>{props.label}</Label> : null}
        <div
          ref={accessibilityRef as never}
          role="group"
          className={cn(
            "flex flex-wrap gap-2",
            props.displayStyle === "checkbox" && "flex-col items-start",
          )}
        >
          {(props.options ?? []).map((option) => (
            <Button
              key={option.value}
              type="button"
              variant={selected.includes(option.value) ? "default" : "outline"}
              size="sm"
              aria-pressed={selected.includes(option.value)}
              onClick={() => toggle(option.value)}
            >
              {option.label}
            </Button>
          ))}
        </div>
        {props.validationErrors?.length ? (
          <div ref={validationErrorsRef} className="text-xs text-destructive">
            {props.validationErrors.join(" ")}
          </div>
        ) : null}
      </div>
    );
  },
);

/** The basic catalog's button variants, mapped onto shadcn variants. */
const BUTTON_VARIANTS = {
  primary: "default",
  secondary: "secondary",
  outlined: "outline",
  danger: "destructive",
} as const;

const ShadcnButton = createComponentImplementation(ButtonApi, ({ props, buildChild }) => (
  <Button
    type="button"
    variant={BUTTON_VARIANTS[props.variant as keyof typeof BUTTON_VARIANTS] ?? "secondary"}
    onClick={() => void props.action()}
  >
    {buildChild(props.child)}
  </Button>
));

const ShadcnCard = createComponentImplementation(CardApi, ({ props, buildChild }) => (
  <Card className="py-4">
    <CardContent className="px-4">{buildChild(props.child)}</CardContent>
  </Card>
));

const JUSTIFY = {
  start: "justify-start",
  end: "justify-end",
  center: "justify-center",
  spaceBetween: "justify-between",
  spaceAround: "justify-around",
  spaceEvenly: "justify-evenly",
  stretch: "justify-stretch",
} as const;

const ALIGN = {
  start: "items-start",
  center: "items-center",
  end: "items-end",
  stretch: "items-stretch",
} as const;

/** One resolved child: a bare id, or an id + data path for template lists. */
type ChildRef = string | { id: string; basePath?: string };

function renderChildren(
  children: ChildRef[] | undefined,
  buildChild: (id: string, basePath?: string) => React.ReactNode,
) {
  return (children ?? []).map((child, index) => (
    <Fragment key={index}>
      {typeof child === "string" ? buildChild(child) : buildChild(child.id, child.basePath)}
    </Fragment>
  ));
}

/** The templates' children carry their data path on the ref. */
const ShadcnColumn = createComponentImplementation(
  ColumnApi,
  ({ props, buildChild }) => (
    <div
      className={cn(
        "flex flex-col gap-3",
        JUSTIFY[props.justify as keyof typeof JUSTIFY] ?? "justify-start",
        ALIGN[props.align as keyof typeof ALIGN] ?? "items-stretch",
      )}
    >
      {renderChildren(props.children as ChildRef[] | undefined, buildChild)}
    </div>
  ),
);

const ShadcnRow = createComponentImplementation(
  RowApi,
  ({ props, buildChild }) => (
    <div
      className={cn(
        "flex flex-wrap gap-2",
        JUSTIFY[props.justify as keyof typeof JUSTIFY] ?? "justify-start",
        ALIGN[props.align as keyof typeof ALIGN] ?? "items-center",
      )}
    >
      {renderChildren(props.children as ChildRef[] | undefined, buildChild)}
    </div>
  ),
);

/** The component set this demo's declarations use, in shadcn clothing. */
export const shadcnCatalog = new Catalog(
  SHADCN_CATALOG_ID,
  "1.0",
  [
    ShadcnText,
    ShadcnTextField,
    ShadcnChoicePicker,
    ShadcnButton,
    ShadcnCard,
    ShadcnColumn,
    ShadcnRow,
  ],
  // the basic catalog's renderer functions (`required`, `length`, …) so the
  // declarations' `@checks` evaluate and render errors client-side too
  BASIC_FUNCTIONS,
);
