import { jobs } from "./jobs";
import { boards } from "./boards";
import { settings } from "./settings";
import { audit } from "./audit";
import { accounts } from "./accounts";
import { rentals } from "./rentals";
import { auth } from "./auth";
import { dtbs } from "./dtbs";
import { sessions } from "./sessions";

export const api = {
  ...jobs,
  ...boards,
  ...settings,
  ...audit,
  ...accounts,
  ...rentals,
  ...auth,
  ...dtbs,
  ...sessions,
};
