# How a new version is released

The order matters: the website and the app must not promise what cannot be downloaded yet. So the
dictionaries come first, then the apps, and the website last.

1. **Check.** Run `tools/verify.sh`. Push the branch, and wait for *Android* and *Desktop betas* on
   GitHub. Look at the pictures they keep, as a test does not see everything.
2. **Dictionaries**, only when they changed. Make them with `tools/dictionaries`, and put them on the
   release named `dictionaries`. Kruthi and the website link to that name, so it never changes. Open
   both links afterwards.
3. **Betas.** Move the tag, which builds and tests them and puts them on the public page:

       git tag -f beta && git push -f origin beta

   Download one from the page and open it. `SHA256SUMS.txt` beside them lists what each file should be.
4. **Website.** Merge the branch into `main`, which publishes what is in `site/`. Until then the old
   website stays, which describes the old app.

Android phones need a higher number for each build. GitHub gives one from the count of its builds.
The key that signs releases is not in this repository. Test builds of the Android app are signed
with a public test key instead.

**If something is wrong**, move the tag `beta` back to the commit before and push it, which builds that
version again. A library that a newer Kruthi has opened may not open in an older one, which then says so
and changes nothing. When that changes, say so in
`packaging/beta.md`.
