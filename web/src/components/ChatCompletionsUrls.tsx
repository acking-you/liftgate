import type * as React from "react";
import { CopyRows } from "@/components/CopyButton";
import { useGateway } from "@/hooks/gateway";
import { chatCompletionsUrls } from "@/lib/probe-sse";

/** SDK clients take just the base URL. Raw HTTP clients need the entire POST URL. */
export function ChatCompletionsUrls({
  providerId,
  passthrough,
}: {
  providerId?: string;
  passthrough?: boolean;
}): React.JSX.Element {
  const { client } = useGateway();
  const { baseUrl, endpoint } = chatCompletionsUrls(client.origin, providerId, passthrough);
  return (
    <CopyRows
      wrap
      labelClassName="w-[60px]"
      rows={[
        ["Base URL", baseUrl],
        ["POST", endpoint],
      ]}
    />
  );
}
