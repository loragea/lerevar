import { z } from "zod";

/** The same rule as `require_server_password` in `lerevar-core`. */
export const serverPasswordSchema = (required: boolean) =>
  z.string().refine((password) => !required || password.trim() !== "", {
    message: "A server password is required",
  });
