import { z } from "zod";

/** TES3MP's own word for "no password": it lets everyone in. */
const OPEN = ["", "blankpassword"];

/** The same rule as `require_server_password` in `lerevar-core`. */
export const serverPasswordSchema = (required: boolean) =>
  z.string().refine((password) => !required || !OPEN.includes(password.trim()), {
    message: "A server password is required",
  });
