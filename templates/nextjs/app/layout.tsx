// SPDX-License-Identifier: Apache-2.0
import type { ReactNode } from "react";

export const metadata = { title: "Shop" };

export default function RootLayout({ children }: { children: ReactNode }) {
  return (
    <html lang="en">
      <body>{children}</body>
    </html>
  );
}
