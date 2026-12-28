import { Link } from "react-router-dom";
import { Button } from "@/components/ui/button";
import { ListLayoutProvider } from "@/components/list-layout";

export function Heading({
  title,
  text,
  action,
}: {
  title: string;
  text: string;
  action?: React.ReactNode;
}) {
  return (
    <div className="member-heading">
      <div>
        <h1>{title}</h1>
        <p>{text}</p>
      </div>
      {action}
    </div>
  );
}
export function RentalActions() {
  return (
    <Button asChild>
      <Link to="/rental-request">申请租赁</Link>
    </Button>
  );
}
export function MemberList({
  children,
  storageKey,
}: {
  children: React.ReactNode;
  storageKey: string;
}) {
  return (
    <ListLayoutProvider storageKey={`member:${storageKey}`}>
      <section className="member-card member-list">{children}</section>
    </ListLayoutProvider>
  );
}
