export function Health({ apiReady }: { apiReady: boolean }) {
  return (
    <p className="health">
      {apiReady ? (
        <>
          <span className="dot ok" />
          API <strong>готов</strong>
        </>
      ) : (
        <>
          <span className="dot" />
          API <strong>недоступен</strong>
        </>
      )}
    </p>
  );
}
