export interface UserContext {
  mode: "self-hosted" | "cloud";
  // The EFFECTIVE namespace for this request: '' for self-hosted, and for cloud
  // either the user's own 'users/{sub}/' or, for a team member, the shared team
  // owner's 'users/{ownerId}/' — resolved server-side by the AuthGuard from the
  // backend (never carried in the JWT). All key scoping uses this directly.
  prefix: string;
  profileLimit: number; // 0 for unlimited (self-hosted); effective (team) limit for team members
  sub?: string; // the authenticated user id (cloud), or member id (self-hosted)
  // Self-hosted servers with members: the member's role and name.
  role?: "owner" | "member";
  name?: string;
  // Set when the request carries an API key: team management only, never the
  // synced data or the locks. A read-only key has the role of a member.
  apiKey?: string;
}
